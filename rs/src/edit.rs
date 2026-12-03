//! `slack edit <target> <newText>` and `slack tick <target> [n]`: the yargs
//! commands' handlers, runEdit and cmdEdit (ts/cli.ts), with ts/tick.ts
//! (tickText, keepLanePrefix).
//!
//! The message is read back (conversations.replies), the new text worked
//! out — the original with item `n` ticked, or the new text with the
//! original's lane tag kept and `@handles` made mentions — then checked: the
//! URL guard, and an `ask`/`poll` body must stay readable as one unless
//! `--force` (ts/ask.ts askParseMessage, ts/poll.ts pollParseMessage). After
//! the confirm gate, chat.update (without blocks for an ask/poll body), with
//! attribution metadata and a sent-log row of kind `edit`.
//!
//! Errors from cmdEdit reach yargs' `.fail` in the TypeScript: their message
//! as it is, exit 1; runEdit's subscription check words them with
//! friendlySlackError.

use crate::api::Api;
use crate::ask::model::{ask_parse_message, Copies};
use crate::ask::poll_model::poll_parse_message;
use crate::ask::tick::{keep_lane_prefix, tick_text, TickResult};
use crate::attribution::{attribution_enabled, attribution_metadata, capture_attribution};
use crate::config::Config;
use crate::delete::{as_bot_target, code_of, confirms, original, ref_and_ts, self_identity, thrown, truthy_str};
use crate::locales::Packs;
use crate::middleware::Ready;
use crate::reply::settings_stop;
use crate::send::{self, Code, Stop};
use crate::sentlog::{record_sent, RecordSent};
use crate::settings;
use crate::yargs::Argv;
use crate::{gate, js, mentions, out, resolve, urlguard};
use serde_json::{json, Map, Value};

/// What edit reads of a body: askParseMessage's kind ("open", "resolved",
/// "void", "other") and whether pollParseMessage reads a poll.
fn ask_poll(copies: &Copies, text: &str) -> (&'static str, bool) {
    (ask_parse_message(copies, text).kind(), poll_parse_message(copies, text).kind() != "other")
}

struct EditArgs {
    target: String,
    new_text: String,
    allow_url_adjacent: bool,
    force: bool,
    code: Option<Code>,
    channel_id: Option<String>,
    mentions: bool,
    cookie: Option<String>,
    as_bot: bool,
    mention_token: Option<String>,
    mention_cookie: Option<String>,
    /// `slack tick`: `Some(n)`, `n` itself optional.
    tick: Option<Option<f64>>,
    lane_prefix: Option<String>,
}

/// cmdEdit.
fn cmd_edit(api: &Api, cfg: &Config, copies: &Copies, token: &str, a: &EditArgs) -> Result<(), Stop> {
    let cookie = a.cookie.as_deref();
    let (r, ts) = ref_and_ts(&a.target)?;
    let channel_id = match &a.channel_id {
        Some(c) => c.clone(),
        None => resolve::resolve_channel(api, token, &r, cookie)?,
    };
    let Some(original) = original(api, token, &channel_id, &ts, cookie)? else {
        out::err(&format!("Message not found at ts={ts} in channel {channel_id}"));
        out::exit(1)
    };
    let original_text = gate::string(Some(&original), "text").unwrap_or("").to_string();

    let wanted = match a.tick {
        Some(n) => match tick_text(&original_text, n) {
            TickResult::Ticked { text, .. } => text,
            TickResult::Already { n } => {
                out::out(&format!("already ticked ({}.)", js::num_to_string(n)));
                out::exit(0)
            }
            TickResult::None => {
                out::err("Error: the message has no ⬜ <n>. item");
                out::exit(2)
            }
            TickResult::Missing { n } => {
                out::err(&format!("Error: the message has no ⬜ {}. item", js::num_to_string(n)));
                out::exit(2)
            }
            TickResult::Ambiguous { open } => {
                let list = open.iter().map(|n| js::num_to_string(*n)).collect::<Vec<_>>().join(", ");
                out::err(&format!("Error: several open items ({list}): name one, e.g. slack tick <target> {}", js::num_to_string(open[0])));
                out::exit(2)
            }
        },
        None => keep_lane_prefix(&original_text, &a.new_text, a.lane_prefix.as_deref()),
    };

    let new_text = if a.mentions && a.tick.is_none() {
        let mention_cookie = a.mention_cookie.as_deref().or(cookie).filter(|c| !c.is_empty());
        let r = mentions::encode_mentions_detailed(api, a.mention_token.as_deref().unwrap_or(token), &wanted, Some(&channel_id), mention_cookie)?;
        for line in mentions::mention_warnings(&r.unresolved) {
            out::err_plain(&format!("warn: {line}"));
        }
        r.text
    } else {
        wanted
    };

    let mut warn = |m: &str| out::err(m);
    urlguard::guard_url_boundaries(&new_text, a.allow_url_adjacent, &mut warn, &urlguard::ALL_SIDES, true).map_err(Stop::Error)?;

    // An ask or poll body is read back by collect: an edit may not break it.
    let (ask_before, is_poll) = ask_poll(copies, &original_text);
    let (ask_after, poll_after) = ask_poll(copies, &new_text);
    let breaks = if is_poll { !poll_after } else { ask_before != "other" && (ask_after == "other" || (ask_before != "open" && ask_after == "open")) };
    if breaks && !a.force {
        let what = if is_poll {
            "a `slack poll`".to_string()
        } else {
            let state = match ask_before {
                "open" => "open",
                "resolved" => "answered",
                _ => "void",
            };
            format!("a `slack ask` question ({state})")
        };
        let how = if is_poll || ask_after == "other" {
            "the new text would no longer read back as one (collect could not find the question, the pills or the answer)"
        } else {
            "the new text would turn it back into an OPEN question"
        };
        let tail = if is_poll { "  Edit it anyway with --force.".to_string() } else { format!("  To retire it:  slack ask --void='{}' --reason '…'\n  Edit it anyway with --force.", a.target) };
        out::err(&format!("Error: this message is {what}, and {how}.\n{tail}"));
        out::exit(1);
    }
    let guarded = breaks;

    let me = self_identity(api, token, cookie)?;
    let self_user = me.as_ref().map_or("", |s| s.user_id.as_str());
    let code = if guarded {
        gate::safety_code(&["force-edit-ask-poll", &original_text, &new_text, self_user])
    } else {
        gate::safety_code(&[&original_text, &new_text, self_user])
    };
    if !confirms(a.code.as_ref(), &code) {
        let mut lines: Vec<String> = Vec::new();
        if guarded {
            lines.push(format!("⚠ --force: rewriting a `slack {}` message by hand — collect may no longer read it back", if is_poll { "poll" } else { "ask" }));
        }
        lines.push("--- Editing as -------------------------------".into());
        lines.push(gate::from_line(me.as_ref(), a.as_bot, None));
        lines.push("--- Original message -------------------------".into());
        lines.extend(original_text.split('\n').map(|l| format!("  {l}")));
        lines.push("--- Replacing with ---------------------------".into());
        lines.extend(new_text.split('\n').map(|l| format!("  {l}")));
        lines.push("--------------------------------────────────".into());
        let clock = gate::clock_line(cfg, crate::quiet::now_ms(), None)?;
        gate::require_code(a.code.as_ref().map(|c| c.text.as_str()), &code, &lines, clock.as_deref());
    }

    let attribution = attribution_enabled(cfg).then(|| capture_attribution(cfg));
    let metadata = attribution.as_ref().map(|at| attribution_metadata("edit", at));
    // An ask/poll body goes up without blocks, so Slack keeps its text.
    let askish = ask_before != "other" || ask_after != "other" || is_poll || poll_after;
    let mut body = Map::new();
    body.insert("channel".into(), Value::from(channel_id.clone()));
    body.insert("ts".into(), Value::from(ts.clone()));
    body.insert("text".into(), Value::from(new_text.clone()));
    if !askish {
        body.insert("blocks".into(), json!([{ "type": "markdown", "text": new_text }]));
    }
    out::commit_write("chat.update");
    let resp = send::post_with_metadata(api, token, "chat.update", body, metadata, cookie)?;
    let new_ts = js::to_string(Some(js::coalesce(js::get(Some(&resp), "ts"), None).unwrap_or(&Value::String(ts.clone()))));
    out::out(&format!("✓ Edited (ts: {new_ts})"));
    if let Some(at) = &attribution {
        record_sent(
            cfg,
            &RecordSent {
                kind: "edit",
                team: me.as_ref().map(|s| s.team.as_str()),
                channel: &channel_id,
                target: Some(&a.target),
                ts: &ts,
                thread_ts: None,
                permalink: None,
                text: &new_text,
                as_bot: a.as_bot,
                attribution: at,
            },
        );
    }
    Ok(())
}

/// runEdit, shared by `edit` and `tick` (`tick`: `Some(n)`).
fn run_edit(ready: &Ready, argv: &Argv, tick: Option<Option<f64>>) -> ! {
    let cfg = &ready.cfg;
    let Some(target_s) = argv.str("target").map(str::to_string) else { out::hand_back() };
    let new_text = match argv.get("newText") {
        None | Some(Value::Null) => None,
        Some(Value::String(t)) => Some(t.clone()),
        Some(_) => out::hand_back(),
    };
    let (Ok(code), Ok(channel_id)) = (code_of(argv), truthy_str(argv, "channel-id")) else { out::hand_back() };
    let Some(user_token) = ready.token.clone() else { out::hand_back() };
    let Ok(api) = Api::new(cfg) else { out::hand_back() };
    // ASK_COPY, which the ask and poll parsers read: from the language packs.
    let Ok(copies) = Packs::new(cfg).and_then(|p| Copies::load(&p)) else { out::hand_back() };
    let scope = settings::find_scope(cfg).map_err(settings_stop).unwrap_or_else(|e| thrown(e));
    let settings = settings::read_settings(&scope).map_err(settings_stop).unwrap_or_else(|e| thrown(e));
    if settings.restrict_to_subscriptions {
        ready.tok();
        let check = || -> Result<bool, Stop> {
            let place = send::message_place(&api, cfg, &user_token, &target_s, ready.cookie.as_deref())?;
            let aliases = settings::list_aliases(&scope).map_err(settings_stop)?;
            Ok(aliases.iter().any(|a| a.sub.channel == place.channel && a.sub.thread_ts.as_deref().is_none_or(|t| t == place.root)))
        };
        match check() {
            Ok(true) => {}
            Ok(false) => {
                out::err(&format!("Error: that message is not in one of {}'s subscriptions (restrict_to_subscriptions)", scope.dir));
                out::exit(2)
            }
            Err(e) => send::fail(e),
        }
    }
    let flag = |k: &str| tick.is_none() && js::truthy(argv.get(k));
    let mut new_text = new_text.unwrap_or_default();
    if flag("fix-urls") && !new_text.is_empty() {
        new_text = urlguard::fix_url_boundaries(&new_text);
    }
    let mut a = EditArgs {
        target: target_s,
        new_text,
        allow_url_adjacent: tick.is_none() && argv.get("allow-url-adjacent") == Some(&Value::Bool(true)),
        force: flag("force"),
        code,
        channel_id,
        mentions: tick.is_none() && argv.get("mentions") != Some(&Value::Bool(false)),
        cookie: None,
        as_bot: false,
        mention_token: None,
        mention_cookie: None,
        tick,
        lane_prefix: settings.prefix.clone(),
    };
    let token = if js::truthy(argv.get("as-bot")) {
        let (bot, dm) = as_bot_target(&api, ready, &a.target, a.channel_id.as_deref()).unwrap_or_else(|e| thrown(e));
        if a.channel_id.is_none() {
            a.channel_id = dm;
        }
        a.as_bot = true;
        a.mention_token = Some(user_token.clone());
        a.mention_cookie = ready.cookie.clone().filter(|c| !c.is_empty());
        bot
    } else {
        ready.tok();
        a.cookie = ready.cookie.clone().filter(|c| !c.is_empty());
        user_token
    };
    match cmd_edit(&api, cfg, &copies, &token, &a) {
        Ok(()) => out::exit(0),
        Err(e) => thrown(e),
    }
}

/// The `edit` handler.
pub fn edit(ready: &Ready, argv: &Argv) -> ! {
    run_edit(ready, argv, None)
}

/// The `tick` handler: runEdit with `tick: { n }` and no mentions.
pub fn tick(ready: &Ready, argv: &Argv) -> ! {
    let n = match argv.get("n") {
        None | Some(Value::Null) => None,
        Some(Value::Number(n)) => n.as_f64(),
        Some(_) => out::hand_back(),
    };
    run_edit(ready, argv, Some(n))
}
