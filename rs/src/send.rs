//! `slack send <target> <message>`: the yargs command's handler (the `--to`
//! check), runSend (stdin, the empty message, --fix-urls, --as-bot) and
//! cmdSend (ts/cli.ts), step by step and request by request in the
//! TypeScript's order: the target, the choice hint, the channel, the DM to
//! yourself, escapes and the URL guard, mentions, the preview's context, the
//! untagged-name lint, the unreplied and duplicate guards, the confirm gate;
//! then the post (with attribution metadata), its permalink, the sent log,
//! and after a bot DM the bot's messaging diagnosis.
//!
//! main() has parsed the command line (rs/src/yargs.rs) and run the global
//! middleware before `run` is called; `opts` reads the argv as runSend does.
//! Before the post (or a conversations.open) anything this port cannot vouch
//! for is handed back, with stdin given back if it was read; from the post
//! on, every failure is reported here, as the TypeScript reports it.

use crate::api::{Api, Fail};
use crate::attribution::{attribution_enabled, attribution_metadata, capture_attribution};
use crate::cache::{Cache, Lookups};
use crate::cli;
use crate::config::{Config, HandBack};
use crate::gate::{self, SelfId};
use crate::locales::Packs;
use crate::mentions::{self, Reason};
use crate::sentlog::{record_sent, RecordSent};
use crate::target::{self, Ref};
use crate::middleware::Ready;
use crate::yargs::Argv;
use crate::{escapes, guards, js, newlines, out, resolve, urlguard};
use serde_json::{json, Map, Value};

/// `--code` as runSend keeps it (only when truthy): a string, or the array
/// yargs makes of a repeated option, which never equals a code.
#[derive(Clone, Debug, PartialEq)]
pub struct Code {
    /// `${args.code}`.
    pub text: String,
    /// Whether `args.code !== code` can be false.
    pub matchable: bool,
}

/// The send command's argv, as the handler and runSend read it.
#[derive(Debug, PartialEq)]
pub struct Opts {
    pub target: String,
    /// As yargs gives it: `""` for a lone `-`.
    pub message: String,
    pub code: Option<Code>,
    /// `argv["allow-url-adjacent"] === true`.
    pub allow_url_adjacent: bool,
    pub fix_urls: bool,
    pub channel_id: Option<String>,
    pub user_id: Option<String>,
    pub as_bot: bool,
    pub broadcast: bool,
    /// `argv.mentions !== false`.
    pub mentions: bool,
    pub to: Option<String>,
    pub json: bool,
    pub any_thread: bool,
}

/// An option given more than once: yargs makes an array of it, which the
/// TypeScript carries on with, into its runtime's TypeError or into the
/// request as it is (`channel: ["C1", "C2"]`). Refused here, before anything
/// is sent.
pub fn given_twice(key: &str) -> ! {
    out::err(&format!("Error: --{key} was given more than once"));
    out::exit(1)
}

/// `argv[key]` where the TypeScript reads a string: `None` when undefined, a
/// string as it is, any other value as `String(x)` writes it; an array (the
/// option given twice) is `given_twice`.
pub fn arg_str(argv: &Argv, key: &str) -> Option<String> {
    match argv.get(key) {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.clone()),
        Some(Value::Array(_)) => given_twice(key),
        v => Some(js::to_string(v)),
    }
}

/// `argv[key]` where the TypeScript reads a number: `None` when undefined,
/// any other value as `Number(x)` reads it; an array is `given_twice`.
pub fn arg_number(argv: &Argv, key: &str) -> Option<f64> {
    match argv.get(key) {
        None | Some(Value::Null) => None,
        Some(Value::Array(_)) => given_twice(key),
        v => Some(js::to_number(v)),
    }
}

/// A string option read as `if (argv[key])`: `Some` only when truthy (see
/// `arg_str`).
pub fn arg_truthy(argv: &Argv, key: &str) -> Option<String> {
    if js::truthy(argv.get(key)) {
        arg_str(argv, key)
    } else {
        None
    }
}

/// `--code` as the handlers keep it (only when truthy): a string, or
/// `String(x)` of anything else (the array yargs makes of a repeated
/// option), which never equals a code.
pub fn truthy_code(argv: &Argv) -> Option<Code> {
    match argv.get("code") {
        Some(Value::String(c)) if !c.is_empty() => Some(Code { text: c.clone(), matchable: true }),
        v if js::truthy(v) => Some(Code { text: js::to_string(v), matchable: false }),
        _ => None,
    }
}

/// The token the middleware resolved for a command that needs one.
pub fn token_of(ready: &Ready) -> String {
    match &ready.token {
        Some(t) => t.clone(),
        None => {
            out::err("Error: no Slack token was resolved for this command");
            out::exit(1)
        }
    }
}

/// The argv as the send command's handler and runSend read it.
pub fn opts(argv: &Argv) -> Opts {
    let flag = |k: &str| js::truthy(argv.get(k));
    Opts {
        target: arg_str(argv, "target").unwrap_or_default(),
        message: arg_str(argv, "message").unwrap_or_default(),
        code: truthy_code(argv),
        allow_url_adjacent: argv.get("allow-url-adjacent") == Some(&Value::Bool(true)),
        fix_urls: flag("fix-urls"),
        channel_id: arg_truthy(argv, "channel-id"),
        user_id: arg_truthy(argv, "user-id"),
        as_bot: flag("as-bot"),
        broadcast: flag("broadcast"),
        mentions: argv.get("mentions") != Some(&Value::Bool(false)),
        to: arg_truthy(argv, "to"),
        json: flag("json"),
        any_thread: flag("any-thread"),
    }
}

/// `process.argv.slice(2)`: the arguments as given (`@who` included), less
/// the `--` bun drops when it comes right after the script.
fn raw_args() -> Vec<String> {
    let args: Vec<String> = std::env::args_os().skip(1).map(|a| a.to_string_lossy().into_owned()).collect();
    match args.first() {
        Some(a) if a == "--" => args[1..].to_vec(),
        _ => args,
    }
}

/// A hand-back from here: stdin first put back if it was read.
pub fn hand_back() -> ! {
    escapes::give_back_stdin();
    out::hand_back()
}

pub fn hand_back_on<T>(r: Result<T, HandBack>) -> T {
    r.unwrap_or_else(|HandBack| hand_back())
}

/// Where a message sits (ts/scope.ts MessagePlace).
#[derive(Clone, Debug, PartialEq)]
pub struct MessagePlace {
    pub channel: String,
    pub ts: String,
    pub root: String,
}

/// Why a command stopped before it finished.
pub enum Stop {
    /// Only the JavaScript can answer.
    HandBack,
    /// A thrown Error: its message.
    Error(String),
}

impl From<Fail> for Stop {
    fn from(f: Fail) -> Stop {
        match f {
            Fail::HandBack => Stop::HandBack,
            e => Stop::Error(e.message()),
        }
    }
}

impl From<HandBack> for Stop {
    fn from(_: HandBack) -> Stop {
        Stop::HandBack
    }
}

/// parseTargetThread(s), its throw an Error.
pub fn target_thread(cfg: &Config, s: &str) -> Result<Ref, Stop> {
    match target::parse_target_thread(cfg, s, true)? {
        Ok(r) => Ok(r),
        Err(message) => Err(Stop::Error(message)),
    }
}

/// ts/cli.ts messagePlace: the channel and thread root of the message a
/// permalink (or `#chan:<ts>`) names — `?thread_ts=` settles it, otherwise
/// the thread is read (`thread_not_found`: a top-level message).
pub fn message_place(api: &Api, cfg: &Config, token: &str, target_s: &str, cookie: Option<&str>) -> Result<MessagePlace, Stop> {
    let (r, ts, mut root) = match target::parse_slack_permalink(target_s) {
        Some(url) => (url.channel, url.ts, url.thread_ts),
        None => {
            let p = target_thread(cfg, target_s)?;
            (p.r#ref, p.ts, None)
        }
    };
    let Some(ts) = ts.filter(|t| !t.is_empty()) else {
        return Err(Stop::Error(format!("--to needs a message permalink (or #chan:<ts>), got \"{target_s}\"")));
    };
    let channel = resolve::resolve_channel(api, token, &r, cookie)?;
    if root.as_deref().is_none_or(str::is_empty) {
        match api.get(token, "conversations.replies", &[("channel", &channel), ("ts", &ts), ("limit", "1")], cookie) {
            Ok(mut resp) => {
                newlines::repair_messages(&mut resp).map_err(|_| Stop::HandBack)?;
                let msgs = resolve::elements(js::get(Some(&resp), "messages"))?;
                let own = msgs.iter().find(|m| js::get(Some(m), "ts") == Some(&Value::String(ts.clone()))).or(msgs.first());
                root = Some(match js::get(own.filter(|m| m.is_object()), "thread_ts") {
                    Some(Value::String(t)) => t.clone(),
                    _ => ts.clone(),
                });
            }
            Err(Fail::HandBack) => return Err(Stop::HandBack),
            Err(e) => {
                let m = e.message();
                if !m.contains("thread_not_found") {
                    return Err(Stop::Error(m));
                }
                root = Some(ts.clone());
            }
        }
    }
    Ok(MessagePlace { channel, ts, root: root.unwrap_or_default() })
}

/// ts/scope.ts threadMismatch: why the destination is not where the
/// answered message lives, or `None` when it is.
pub fn thread_mismatch(channel: &str, thread_ts: Option<&str>, answered: &MessagePlace) -> Option<String> {
    if channel == answered.channel && thread_ts == Some(answered.root.as_str()) {
        return None;
    }
    let where_ = |c: &str, t: Option<&str>| match t {
        Some(t) if !t.is_empty() => format!("{c} thread {t}"),
        _ => format!("{c} (top level)"),
    };
    Some(format!(
        "the message you are answering ({}) is in {}, but the destination is {}.\n  Drop the destination to reply where the message is:  slack reply --to <permalink> '…'\n  Or pass --any-thread if the other thread is really meant.",
        answered.ts,
        where_(&answered.channel, Some(&answered.root)),
        where_(channel, thread_ts)
    ))
}

/// The `--to` check of the send command: the destination must be the thread
/// of the message answered. `Some((code, message))` is the exit.
fn to_check(api: &Api, cfg: &Config, token: &str, cookie: Option<&str>, target_s: &str, to: &str) -> Result<Option<(i32, String)>, Stop> {
    let answered = message_place(api, cfg, token, to, cookie)?;
    let (channel, thread_ts) = if target::parse_slack_permalink(target_s).is_some() {
        let p = message_place(api, cfg, token, target_s, cookie)?;
        (p.channel, Some(p.root))
    } else {
        let q = target_thread(cfg, target_s)?;
        (resolve::resolve_channel(api, token, &q.r#ref, cookie)?, q.ts)
    };
    let thread_ts = thread_ts.filter(|t| !t.is_empty());
    Ok(thread_mismatch(&channel, thread_ts.as_deref(), &answered).map(|why| (2, format!("Error: {why}"))))
}

/// What cmdSend is given (SendArgs).
struct Args<'a> {
    target: &'a str,
    message: String,
    code: Option<Code>,
    allow_url_adjacent: bool,
    channel_id: Option<String>,
    user_id: Option<String>,
    as_bot: bool,
    broadcast: bool,
    json: bool,
    mentions: bool,
    mention_token: String,
    mention_cookie: Option<String>,
    cookie: Option<String>,
}

/// selfLookup: authScopes for the acting token, at most once; `None` when it
/// fails (the gate still renders).
struct SelfLookup {
    done: Option<Option<SelfId>>,
}

impl SelfLookup {
    /// `selfPending = getSelf()`: auth.test sent at once, its answer taken in
    /// as the requests after it go out (`crate::api::land_seed`).
    fn start(api: &Api, token: &str, cookie: Option<&str>) -> Result<SelfLookup, Stop> {
        let me = match api.auth_scopes_started(token, cookie) {
            Ok(a) => SelfId::from_values(&a.user_id, &a.user, &a.bot_id, &a.team),
            // selfIdentity: whatever goes wrong is "unknown".
            Err(_) => None,
        };
        Ok(SelfLookup { done: Some(me) })
    }

    fn get(&mut self, api: &Api, token: &str, cookie: Option<&str>) -> Result<Option<SelfId>, Stop> {
        crate::api::land_seed();
        if let Some(s) = &self.done {
            return Ok(s.clone());
        }
        let me = match api.auth_scopes(token, cookie) {
            Ok(a) => SelfId::from_values(&a.user_id, &a.user, &a.bot_id, &a.team),
            Err(_) => None,
        };
        self.done = Some(me.clone());
        Ok(me)
    }
}

/// `typeof m[key] === "string" ? m[key] : undefined`.
fn str_of(m: Option<&Value>, key: &str) -> Option<String> {
    gate::string(m, key).map(str::to_string)
}

/// What ts/slack.ts send posts.
pub struct Post<'a> {
    pub channel: &'a str,
    pub text: &'a str,
    pub thread_ts: Option<&'a str>,
    /// "Also send to channel", for a thread reply.
    pub broadcast: bool,
    /// attributionMetadata, when attribution is on.
    pub metadata: Option<Value>,
}

/// ts/slack.ts send → postWithMetadata: the message with markdown blocks,
/// the thread, the broadcast and the metadata (once more without it when
/// Slack refuses the metadata itself); its `ts ?? ""`.
pub fn post_message(api: &Api, token: &str, p: Post, cookie: Option<&str>) -> Result<Value, Fail> {
    let mut body = Map::new();
    body.insert("channel".into(), Value::from(p.channel));
    body.insert("text".into(), Value::from(p.text));
    body.insert("blocks".into(), json!([{ "type": "markdown", "text": p.text }]));
    if let Some(t) = p.thread_ts {
        body.insert("thread_ts".into(), Value::from(t));
        if p.broadcast {
            body.insert("reply_broadcast".into(), Value::Bool(true));
        }
    }
    let resp = post_with_metadata(api, token, "chat.postMessage", body, p.metadata, cookie)?;
    Ok(js::coalesce(js::get(Some(&resp), "ts"), None).cloned().unwrap_or_else(|| Value::String(String::new())))
}

/// ts/slack.ts postWithMetadata: `body` with the metadata, posted once more
/// without it when Slack refuses the metadata itself.
pub fn post_with_metadata(api: &Api, token: &str, method: &str, body: Map<String, Value>, metadata: Option<Value>, cookie: Option<&str>) -> Result<Value, Fail> {
    let Some(md) = metadata else { return api.post(token, method, &Value::Object(body), cookie) };
    let mut with = body.clone();
    with.insert("metadata".into(), md);
    match api.post(token, method, &Value::Object(with), cookie) {
        Ok(r) => Ok(r),
        Err(e) if is_metadata_error(&e) => api.post(token, method, &Value::Object(body), cookie),
        Err(e) => Err(e),
    }
}

/// isMetadataError: `/: (invalid_metadata\w*|metadata_\w+)$/`.
pub fn is_metadata_error(e: &Fail) -> bool {
    let Fail::Error(m) = e else { return false };
    let Some(at) = m.rfind(": ") else { return false };
    let code = &m[at + 2..];
    let word = |s: &str| s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
    (code.starts_with("invalid_metadata") && word(code)) || (code.len() > "metadata_".len() && code.starts_with("metadata_") && word(code))
}

/// ts/slack.ts getPermalink: `permalink ?? ""`.
pub fn get_permalink(api: &Api, token: &str, channel: &str, ts: &str, cookie: Option<&str>) -> Result<Value, Fail> {
    let resp = api.get(token, "chat.getPermalink", &[("channel", channel), ("message_ts", ts)], cookie)?;
    Ok(js::coalesce(js::get(Some(&resp), "permalink"), None).cloned().unwrap_or_else(|| Value::String(String::new())))
}

/// cmdSend. Returns after the post; the confirm gate exits itself.
fn cmd_send(api: &Api, cfg: &Config, packs: &Packs, token: &str, a: &Args) -> Result<(), Stop> {
    let place = target_thread(cfg, a.target)?;
    let thread_ts = place.ts.clone().filter(|t| !t.is_empty());
    let cookie = a.cookie.as_deref();

    if a.code.is_none() && guards::choice_question_lang(packs, &a.message)?.is_some() {
        out::err(&guards::choice_hint(a.target));
    }

    // Identity of the token that will post: asked first, answered as the
    // rest goes out (selfPending).
    let mut me = SelfLookup::start(api, token, cookie)?;
    let channel_id = if let Some(c) = &a.channel_id {
        c.clone()
    } else if let Some(u) = &a.user_id {
        resolve::open_dm(api, token, u, cookie)?
    } else {
        resolve::resolve_channel(api, token, &place.r#ref, cookie)?
    };

    // Three lookups start together (ts/cli.ts cmdSend): the recipient's
    // conversations.info (a DM), the gate's destination label (without
    // --code; the same conversations.info, or one of a raw channel id), and
    // the context — the thread, or the channel's last message. Whoever waits
    // for the conversations.info shares its one answer.
    let dm = channel_id.starts_with('D');
    let info = (dm || (a.code.is_none() && gate::dest_needs_info(&place.r#ref))).then(|| gate::conversation_info(api, token, &channel_id, cookie));
    let context = match &thread_ts {
        Some(tt) => api.get(token, "conversations.replies", &[("channel", &channel_id), ("ts", tt), ("limit", "100")], cookie),
        None => api.get(token, "conversations.history", &[("channel", &channel_id), ("limit", "1")], cookie),
    };
    // What follows the DM's conversations.info: the other member named (the
    // label), then their zone (the clock).
    let dest = a.code.is_none().then(|| gate::dest_label_with(api, token, &channel_id, &place.r#ref, info.as_ref(), cookie));
    let counterpart = if dm { info.as_ref().and_then(|i| i.as_ref().ok()).and_then(gate::counterpart_in) } else { None };
    let mut lookups = Lookups::new(Cache::new(cfg.home().join(".config").join("slack-cli").join("cache.json")));
    let recipient_tz = counterpart.and_then(|other| gate::user_tz(api, &mut lookups, token, &other, cookie));

    if !a.as_bot {
        let self_id = me.get(api, token, cookie)?.map(|s| s.user_id);
        if dm && info.as_ref().is_some_and(|i| gate::is_self_dm_in(i, self_id.as_deref())) {
            out::err(&guards::self_dm_warning(a.target));
        }
    }

    let raw_message = escapes::unescape_arg(&a.message);
    let mut warn = |m: &str| out::err(m);
    urlguard::guard_url_boundaries(&raw_message, a.allow_url_adjacent, &mut warn, &urlguard::ALL_SIDES, true).map_err(Stop::Error)?;
    let mut message = raw_message.clone();
    let mut report = None;
    if a.mentions {
        let r = mentions::encode_mentions_detailed(api, &a.mention_token, &raw_message, Some(&channel_id), a.mention_cookie.as_deref())?;
        message = r.text.clone();
        for line in mentions::mention_warnings(&r.unresolved) {
            out::err(&format!("⚠ {}", gate::strip_terminal_controls(&line)));
        }
        report = Some(r);
    }

    let mut mention_lines = Vec::new();
    if let Some(r) = report.as_ref().filter(|r| !r.resolved.is_empty() || !r.unresolved.is_empty()) {
        mention_lines.push("--- Mentions ---------------------------------".to_string());
        for x in &r.resolved {
            mention_lines.push(format!("  ✓ {} → @{} ({}) — will notify", gate::strip_terminal_controls(&x.surface), gate::strip_terminal_controls(&x.display), x.user_id));
        }
        for u in &r.unresolved {
            let why = match u.reason {
                Reason::Ambiguous => "ambiguous",
                Reason::Unavailable => "lookup unavailable",
                Reason::NoMatch => "no match",
            };
            mention_lines.push(format!("  ⚠ {} — plain text, NOT notified ({why})", gate::strip_terminal_controls(&u.surface)));
        }
    }

    // The preview's context: the thread's messages, or the channel's last one.
    let mut last_text = String::new();
    let mut last_user = "?".to_string();
    let mut thread_msgs: Vec<Value> = Vec::new();
    let (mut last_user_id, mut last_bot_id, mut last_ts) = (None, None, None);
    if thread_ts.is_some() {
        if let Ok(mut resp) = context {
            newlines::repair_messages(&mut resp).map_err(|_| Stop::HandBack)?;
            thread_msgs = js::array(js::get(Some(&resp), "messages")).iter().map(|m| if m.is_object() { m.clone() } else { json!({}) }).collect();
            let last = thread_msgs.last();
            last_text = str_of(last, "text").unwrap_or_default();
            last_user_id = str_of(last, "user");
            last_bot_id = str_of(last, "bot_id");
            last_ts = str_of(last, "ts");
        }
    } else if let Ok(mut resp) = context {
        newlines::repair_messages(&mut resp).map_err(|_| Stop::HandBack)?;
        let raw: Vec<Value> = js::array(js::get(Some(&resp), "messages")).iter().map(|m| if m.is_object() { m.clone() } else { json!({}) }).collect();
        let last = raw.iter().find(|m| matches!(js::get(Some(m), "subtype"), None | Some(Value::Null)));
        last_text = str_of(last, "text").unwrap_or_default();
        last_user = match (str_of(last, "user"), str_of(last, "username")) {
            (Some(u), _) => gate::user_name(api, token, &u, cookie),
            (None, Some(n)) => n,
            _ => "?".into(),
        };
        let raw_last = raw.first();
        last_user_id = str_of(raw_last, "user");
        last_bot_id = str_of(raw_last, "bot_id");
        last_ts = str_of(raw_last, "ts");
    }

    // The untagged-name lint: skipped for those Slack notifies anyway.
    let notified = match &thread_ts {
        Some(_) => guards::thread_participants(&thread_msgs),
        None => gate::im_counterpart(api, token, &channel_id, cookie).into_iter().collect(),
    };
    // `args.mentionToken ?? token`: without mentions, the sending token.
    let (lint_token, lint_cookie) = if a.mentions { (a.mention_token.as_str(), a.mention_cookie.as_deref()) } else { (token, None) };
    if let Some(found) = mentions::find_untagged_mentions(api, lint_token, &message, lint_cookie)? {
        for u in found {
            if notified.contains(&u.user_id) {
                continue;
            }
            out::err(&format!(
                "⚠ possible untagged mention: {} — @{} won't be notified (did you mean <@{}>?)",
                gate::strip_terminal_controls(&u.surface),
                gate::strip_terminal_controls(&u.display),
                u.user_id
            ));
        }
    }

    // The unreplied guard: the last message is ours.
    let truthy = |v: &Option<String>| v.as_deref().is_some_and(|s| !s.is_empty());
    if cfg.env.get("SLACK_UNREPLIED_WARN") != Some("0") && truthy(&last_ts) && (truthy(&last_user_id) || truthy(&last_bot_id)) {
        let s = me.get(api, token, cookie)?;
        let mine = s.as_ref().is_some_and(|s| {
            (truthy(&last_user_id) && !s.user_id.is_empty() && Some(&s.user_id) == last_user_id.as_ref())
                || (truthy(&last_bot_id) && !s.bot_id.is_empty() && Some(&s.bot_id) == last_bot_id.as_ref())
        });
        if mine {
            let lts = last_ts.clone().unwrap_or_default();
            let mut edit_cmd = format!("slack edit \"#{channel_id}:{lts}\" \"<new text>\" --channel-id {channel_id}");
            if let Ok(p) = get_permalink(api, token, &channel_id, &lts, cookie) {
                if js::truthy(Some(&p)) {
                    edit_cmd = format!("slack edit \"{}\" \"<new text>\"", js::to_string(Some(&p)));
                }
            }
            for line in guards::unreplied_lines(&edit_cmd) {
                out::err(&line);
            }
        }
    }

    // The duplicate guard.
    if thread_ts.is_some() && !thread_msgs.is_empty() {
        if let Some((pct, m)) = guards::duplicate(&message, &thread_msgs)? {
            let line = gate::thread_msg_line(api, token, m, 60, cookie);
            out::err(&format!("⚠ possible duplicate: {pct}% similar to an existing thread message — {line}"));
        }
    }

    let s = me.get(api, token, cookie)?;
    let self_user = s.as_ref().map(|s| s.user_id.clone()).unwrap_or_default();
    let code = gate::safety_code(&[&channel_id, thread_ts.as_deref().unwrap_or(""), &last_text, &message, &self_user]);

    if !a.code.as_ref().is_some_and(|c| c.matchable && c.text == code) {
        let dest = dest.unwrap_or_else(|| gate::dest_label(api, token, &channel_id, &place.r#ref, cookie));
        let from = gate::from_line(s.as_ref(), a.as_bot, None);
        let mut lines: Vec<String> = Vec::new();
        if let Some(tt) = &thread_ts {
            let parent = gate::thread_parent_line(api, token, tt, &thread_msgs, cookie);
            let recent = &thread_msgs[thread_msgs.len().saturating_sub(3)..];
            lines.push("--- Recent messages in thread ----------------".into());
            if recent.is_empty() {
                lines.push("  (thread context unavailable)".into());
            }
            for m in recent {
                lines.push(format!("  {}", gate::thread_msg_line(api, token, m, 60, cookie)));
            }
            lines.extend(mention_lines);
            lines.push("--- Sending ----------------------------------".into());
            lines.push(from);
            lines.push(format!("  → {dest} thread of {parent} — THREAD REPLY"));
        } else {
            let head = gate::mask_secrets(last_text.split('\n').next().unwrap_or(""));
            lines.push("--- Last message in channel ------------------".into());
            lines.push(format!("  {last_user}: {}", gate::slice_utf16(&head, 100)));
            lines.extend(mention_lines);
            lines.push("--- Sending ----------------------------------".into());
            lines.push(from);
            lines.push(format!("  → {dest} — NEW top-level message"));
        }
        lines.push(format!("  Message: {message}"));
        lines.push("--------------------------------────────────".into());
        let clock = gate::clock_line(cfg, crate::quiet::now_ms(), recipient_tz.as_deref())?;
        gate::require_code(a.code.as_ref().map(|c| c.text.as_str()), &code, &lines, clock.as_deref());
    }

    // The post: from here on nothing is handed back.
    let attribution = attribution_enabled(cfg).then(|| capture_attribution(cfg));
    let metadata = attribution.as_ref().map(|at| attribution_metadata("send", at));
    out::commit_write("chat.postMessage");
    let ts = post_message(api, token, Post { channel: &channel_id, text: &message, thread_ts: thread_ts.as_deref(), broadcast: a.broadcast, metadata }, cookie)?;
    let ts_s = js::to_string(Some(&ts));
    let permalink = get_permalink(api, token, &channel_id, &ts_s, cookie).unwrap_or_else(|_| Value::String(String::new()));
    let permalink_s = js::to_string(Some(&permalink));
    if let Some(at) = &attribution {
        let team = s.as_ref().map(|s| s.team.clone());
        record_sent(
            cfg,
            &RecordSent {
                kind: "send",
                team: team.as_deref(),
                channel: &channel_id,
                target: Some(a.target),
                ts: &ts_s,
                thread_ts: thread_ts.as_deref(),
                permalink: Some(&permalink_s),
                text: &message,
                as_bot: a.as_bot,
                attribution: at,
            },
        );
    }
    if a.json {
        let mut o = Map::new();
        o.insert("ok".into(), Value::Bool(true));
        o.insert("channel".into(), Value::from(channel_id.clone()));
        o.insert("ts".into(), ts.clone());
        if let Some(t) = thread_ts.as_deref().filter(|t| !t.is_empty()) {
            o.insert("thread_ts".into(), Value::from(t));
        }
        if js::truthy(Some(&permalink)) {
            o.insert("permalink".into(), permalink.clone());
        }
        out::out(&js::stringify(&Value::Object(o)));
    } else if js::truthy(Some(&permalink)) {
        out::out(&format!("✓ Sent: {permalink_s}"));
    } else {
        out::out(&format!("✓ Sent (ts: {ts_s})"));
    }

    if a.as_bot && channel_id.starts_with('D') {
        if let Some(lines) = crate::doctor::bot_dm_note(api, token, a.target) {
            for line in lines {
                out::err(&line);
            }
        }
    }
    Ok(())
}

/// The handler: the command's --to check, then runSend.
pub fn run(ready: &Ready, argv: &Argv) -> ! {
    let o = opts(argv);
    let args = raw_args();
    let cfg = &ready.cfg;
    let user_token = token_of(ready);
    let ck = ready.cookie.clone();
    let Ok(api) = Api::new(cfg) else { out::hand_back() };

    // The command's own check of --to, before runSend.
    if let Some(to) = o.to.as_deref().filter(|t| !t.is_empty()) {
        if !o.any_thread {
            ready.tok();
            match to_check(&api, cfg, &user_token, ck.as_deref(), &o.target, to) {
                Ok(None) => {}
                Ok(Some((code, message))) => {
                    out::err(&message);
                    out::exit(code);
                }
                Err(e) => fail(e),
            }
        }
    }
    run_send(ready, &o, &args)
}

/// runSend's catch: a thrown error as friendlySlackError words it, exit 1.
pub fn fail(e: Stop) -> ! {
    match e {
        Stop::HandBack => hand_back(),
        Stop::Error(m) => cli::fail(&gate::friendly_slack_error(&m)),
    }
}

/// `process.argv.slice(2)`, for isStdinArg.
pub fn process_args() -> Vec<String> {
    raw_args()
}

/// ts/cli.ts runSend, shared by `send` and `reply`: stdin, the empty
/// message, --fix-urls, --as-bot, then cmdSend. `o` is the argv runSend is
/// given (its `to` and `any_thread` are not read here); `args` the process
/// arguments, for isStdinArg.
pub fn run_send(ready: &Ready, o: &Opts, args: &[String]) -> ! {
    let as_bot = o.as_bot;
    let cfg = &ready.cfg;
    let user_token = token_of(ready);
    // ck(argv) as given to a call, and as runSend keeps it (only when truthy).
    let ck = ready.cookie.clone();
    let user_cookie = ck.clone().filter(|c| !c.is_empty());
    let Ok(api) = Api::new(cfg) else { hand_back() };

    let packs = hand_back_on(Packs::new(cfg));
    let mut message = o.message.clone();
    if escapes::is_stdin_arg(Some(&message), args) {
        message = escapes::stdin_text();
    }
    if js::trim(&message).is_empty() {
        out::err("Error: message is empty");
        out::exit(1);
    }
    if o.fix_urls {
        message = urlguard::fix_url_boundaries(&message);
    }
    let mut a = Args {
        target: &o.target,
        message,
        code: o.code.clone(),
        allow_url_adjacent: o.allow_url_adjacent,
        channel_id: o.channel_id.clone().filter(|c| !c.is_empty()),
        user_id: o.user_id.clone().filter(|u| !u.is_empty()),
        as_bot: false,
        broadcast: o.broadcast,
        json: o.json,
        mentions: o.mentions,
        mention_token: user_token.clone(),
        mention_cookie: user_cookie.clone(),
        cookie: None,
    };
    // `args.mentionToken = tok(argv)`.
    if a.mentions {
        ready.tok();
    }
    let send_token = if as_bot {
        let Some(bot) = ready.bot_token.clone() else {
            out::err("Error: --as-bot needs a bot token, but no xoxb- token was found.\n  Set SLACK_BOT_TOKEN=xoxb-... in ~/.config/slack-cli/.env (or your shell).");
            out::exit(1);
        };
        if a.channel_id.is_none() && a.user_id.is_none() && o.target.starts_with('@') {
            ready.tok();
            match resolve::resolve_user_id(&api, &user_token, &o.target, ck.as_deref()) {
                Ok(u) => a.user_id = Some(u),
                Err(Fail::HandBack) => hand_back(),
                Err(e) => {
                    out::err(&format!(
                        "Error: could not resolve {} to a user for the bot DM.\n  {}\n  Tip: pass --user-id <Uxxxx> to skip the lookup.",
                        o.target,
                        e.message()
                    ));
                    out::exit(1);
                }
            }
        }
        a.as_bot = true;
        bot
    } else {
        ready.tok();
        a.cookie = user_cookie.clone();
        user_token.clone()
    };
    match cmd_send(&api, cfg, &packs, &send_token, &a) {
        Ok(()) => out::exit(0),
        Err(e) => fail(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(args: &[&str]) -> Opts {
        let argv = crate::yargs::handler_argv(&[&["send"], args].concat()).expect("yargs lets it through");
        opts(&argv)
    }

    #[test]
    fn options_as_run_send_reads_them() {
        let o = p(&["#general", "hi"]);
        assert_eq!((o.target.as_str(), o.message.as_str(), o.mentions, o.code.clone()), ("#general", "hi", true, None));
        let o = p(&["#general", "-", "--code", "ab12", "--no-mentions", "--as-bot", "-w", "acme", "--json"]);
        assert_eq!((o.message.as_str(), o.code.as_ref().map(|c| c.text.as_str()), o.mentions, o.as_bot, o.json), ("", Some("ab12"), false, true, true));
        let o = p(&["#g", "x", "--allowUrlAdjacent", "--channelId=C00000001", "--mentions", "false", "--anyThread", "--fix-urls=true"]);
        assert!(o.allow_url_adjacent && o.any_thread && o.fix_urls && !o.mentions);
        assert_eq!(o.channel_id.as_deref(), Some("C00000001"));
        let o = p(&["#g", "x", "--code", "a", "--code", "b"]);
        assert_eq!(o.code, Some(Code { text: "a,b".into(), matchable: false }));
        assert_eq!(p(&["#g", "x", "--code", ""]).code, None);
    }

    #[test]
    fn mismatch() {
        let at = MessagePlace { channel: "C1".into(), ts: "2.000000".into(), root: "1.000000".into() };
        assert_eq!(thread_mismatch("C1", Some("1.000000"), &at), None);
        let why = thread_mismatch("C2", None, &at).unwrap();
        assert!(why.starts_with("the message you are answering (2.000000) is in C1 thread 1.000000, but the destination is C2 (top level).\n"));
        assert!(is_metadata_error(&Fail::Error("Slack error on chat.postMessage: invalid_metadata_format".into())));
        assert!(is_metadata_error(&Fail::Error("Slack error on chat.postMessage: metadata_too_large".into())));
        assert!(!is_metadata_error(&Fail::Error("Slack error on chat.postMessage: metadata_".into())));
        assert!(!is_metadata_error(&Fail::Error("Slack error on chat.postMessage: channel_not_found".into())));
    }
}
