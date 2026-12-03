//! `slack send <target> <message>`: the yargs command's handler (the `--to`
//! check), runSend (stdin, the empty message, --fix-urls, --as-bot) and
//! cmdSend (ts/cli.ts), step by step and request by request in the
//! TypeScript's order: the target, the choice hint, the channel, the DM to
//! yourself, escapes and the URL guard, mentions, the preview's context, the
//! untagged-name lint, the unreplied and duplicate guards, the confirm gate;
//! then the post (with attribution metadata), its permalink, the sent log,
//! and after a bot DM the bot's messaging diagnosis.
//!
//! `parse` takes the argument shapes answered here and hands back the rest;
//! it stands alone so the yargs-shaped parser can replace it. Before the post
//! (or a conversations.open) anything this port cannot vouch for is handed
//! back, with stdin given back if it was read; from the post on, every
//! failure is reported here, as the TypeScript reports it.

use crate::api::{Api, Fail};
use crate::attribution::{attribution_enabled, attribution_metadata, capture_attribution};
use crate::cache::{Cache, Lookups};
use crate::cli::{self, Kind, Opt, GLOBAL};
use crate::config::{Config, HandBack};
use crate::gate::{self, SelfId};
use crate::locales::Packs;
use crate::mentions::{self, Reason};
use crate::sentlog::{record_sent, RecordSent};
use crate::target::{self, Ref};
use crate::{escapes, guards, identity, js, middleware, newlines, out, resolve, urlguard};
use serde_json::{json, Map, Value};

const CODE: Opt = Opt { names: &["--code"], kind: Kind::Name };
const ALLOW_URL_ADJACENT: Opt = Opt { names: &["--allow-url-adjacent"], kind: Kind::Flag };
const FIX_URLS: Opt = Opt { names: &["--fix-urls"], kind: Kind::Flag };
const CHANNEL_ID: Opt = Opt { names: &["--channel-id"], kind: Kind::Name };
const USER_ID: Opt = Opt { names: &["--user-id"], kind: Kind::Name };
const AS_BOT: Opt = Opt { names: &["--as-bot"], kind: Kind::Flag };
const BROADCAST: Opt = Opt { names: &["--broadcast"], kind: Kind::Flag };
const MENTIONS: Opt = Opt { names: &["--mentions"], kind: Kind::Flag };
const NO_MENTIONS: Opt = Opt { names: &["--no-mentions"], kind: Kind::Flag };
const TO: Opt = Opt { names: &["--to"], kind: Kind::Name };
const JSON: Opt = Opt { names: &["--json"], kind: Kind::Flag };
const ANY_THREAD: Opt = Opt { names: &["--any-thread"], kind: Kind::Flag };

/// The options that take a value: a `-` after one is not the message.
const VALUED: [&str; 6] = ["--code", "--channel-id", "--user-id", "--to", "-w", "--workspace"];

/// What stands for a lone `-` while the arguments are parsed.
const DASH: &str = "\u{0}-";

/// The send command's argv, as runSend reads it.
#[derive(Debug, PartialEq)]
pub struct Opts {
    pub target: String,
    /// As yargs gives it: `""` for a lone `-`.
    pub message: String,
    pub code: Option<String>,
    pub allow_url_adjacent: bool,
    pub fix_urls: bool,
    pub channel_id: Option<String>,
    pub user_id: Option<String>,
    pub as_bot: bool,
    pub broadcast: bool,
    pub mentions: bool,
    pub to: Option<String>,
    pub json: bool,
    pub any_thread: bool,
    pub workspace: Option<String>,
    pub as_user: bool,
}

/// The argument shapes answered natively (the arguments after `send`).
/// `None` hands the invocation back.
pub fn parse(args: &[String]) -> Option<Opts> {
    let mut a: Vec<String> = Vec::with_capacity(args.len());
    for (i, x) in args.iter().enumerate() {
        if x == "-" {
            if (i > 0 && VALUED.contains(&args[i - 1].as_str())) || a.iter().any(|y| y == DASH) {
                return None;
            }
            a.push(DASH.into());
        } else if x.starts_with('\u{0}') {
            return None;
        } else {
            a.push(x.clone());
        }
    }
    let opts = [
        &CODE, &ALLOW_URL_ADJACENT, &FIX_URLS, &CHANNEL_ID, &USER_ID, &AS_BOT, &BROADCAST, &MENTIONS, &NO_MENTIONS, &TO, &JSON, &ANY_THREAD, &GLOBAL[0],
        &GLOBAL[1],
    ];
    let p = cli::parse(&a, &opts, 2)?;
    if p.positionals.len() != 2 || p.positionals[0] == DASH || (p.values[7].is_some() && p.values[8].is_some()) {
        return None;
    }
    let mut pos = p.positionals.into_iter();
    let target = pos.next()?;
    let message = pos.next().map(|m| if m == DASH { String::new() } else { m })?;
    let v = |i: usize| p.values[i].clone();
    let on = |i: usize| p.values[i].is_some();
    Some(Opts {
        target,
        message,
        code: v(0),
        allow_url_adjacent: on(1),
        fix_urls: on(2),
        channel_id: v(3),
        user_id: v(4),
        as_bot: on(5),
        broadcast: on(6),
        mentions: !on(8),
        to: v(9),
        json: on(10),
        any_thread: on(11),
        workspace: v(12),
        as_user: on(13),
    })
}

/// A hand-back from here: stdin first put back if it was read.
fn hand_back() -> ! {
    escapes::give_back_stdin();
    out::hand_back()
}

fn hand_back_on<T>(r: Result<T, HandBack>) -> T {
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
fn target_thread(cfg: &Config, s: &str) -> Result<Ref, Stop> {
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
    code: Option<String>,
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
    fn get(&mut self, api: &Api, token: &str, cookie: Option<&str>) -> Result<Option<SelfId>, Stop> {
        if let Some(s) = &self.done {
            return Ok(s.clone());
        }
        let me = match api.auth_scopes(token, cookie) {
            Ok(a) => Some(SelfId::from_values(&a.user_id, &a.user, &a.bot_id, &a.team).ok_or(Stop::HandBack)?),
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
    let resp = match p.metadata {
        None => api.post(token, "chat.postMessage", &Value::Object(body), cookie)?,
        Some(md) => {
            let mut with = body.clone();
            with.insert("metadata".into(), md);
            match api.post(token, "chat.postMessage", &Value::Object(with), cookie) {
                Ok(r) => r,
                Err(e) if is_metadata_error(&e) => api.post(token, "chat.postMessage", &Value::Object(body), cookie)?,
                Err(e) => return Err(e),
            }
        }
    };
    Ok(js::coalesce(js::get(Some(&resp), "ts"), None).cloned().unwrap_or_else(|| Value::String(String::new())))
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

/// ts/botdoctor.ts diagnoseBotMessaging + formatDiagnosis(…, compact): what
/// is said on stderr after a bot DM. `None` when the diagnosis failed.
fn bot_dm_note(api: &Api, token: &str, target_s: &str) -> Option<Vec<String>> {
    let a = api.auth_scopes(token, None).ok()?;
    let mut app_id = Value::String(String::new());
    if js::truthy(Some(&a.bot_id)) {
        let bot = js::to_string(Some(&a.bot_id));
        if let Ok(resp) = api.get(token, "bots.info", &[("bot", &bot)], None) {
            app_id = js::coalesce(js::get(js::get(Some(&resp), "bot"), "app_id"), None).cloned().unwrap_or_else(|| Value::String(String::new()));
        }
    }
    let has = |s: &str| a.scopes.iter().any(|x| x == s);
    let missing_send: Vec<&str> = ["chat:write", "im:write"].into_iter().filter(|s| !has(s)).collect();
    let missing_reply: Vec<&str> = ["im:history", "im:read"].into_iter().filter(|s| !has(s)).collect();
    let app_url = if js::truthy(Some(&app_id)) { format!("https://api.slack.com/apps/{}", js::to_string(Some(&app_id))) } else { "https://api.slack.com/apps".into() };
    if missing_send.is_empty() && missing_reply.is_empty() {
        return Some(vec![format!("Note: if {target_s} can't reply (app messaging may be off), enable Messages Tab: {app_url} → App Home.")]);
    }
    let mut lines = Vec::new();
    if !missing_send.is_empty() {
        lines.push(format!("⚠ This bot CANNOT send DMs — missing scope(s): {}.", missing_send.join(", ")));
    } else {
        lines.push("⚠ This bot can send DMs, but the user's replies will NOT be readable.".into());
    }
    lines.push("  Make escalation DMs two-way:".into());
    lines.push(format!("  1. {app_url} → App Home → enable \"Messages Tab\" and check"));
    lines.push("     \"Allow users to send Slash commands and messages\".".into());
    lines.push(format!("  2. OAuth & Permissions → add Bot Token Scopes: {}", [missing_send, missing_reply].concat().join(", ")));
    lines.push("  3. Reinstall the app to apply the new scopes.".into());
    Some(lines)
}

/// cmdSend. Returns after the post; the confirm gate exits itself.
fn cmd_send(api: &Api, cfg: &Config, packs: &Packs, token: &str, a: &Args) -> Result<(), Stop> {
    let place = target_thread(cfg, a.target)?;
    let thread_ts = place.ts.clone().filter(|t| !t.is_empty());
    let cookie = a.cookie.as_deref();

    if a.code.is_none() && guards::choice_question_lang(packs, &a.message)?.is_some() {
        out::err(&guards::choice_hint(a.target));
    }

    let mut me = SelfLookup { done: None };
    let channel_id = if let Some(c) = &a.channel_id {
        c.clone()
    } else if let Some(u) = &a.user_id {
        resolve::open_dm(api, token, u, cookie)?
    } else {
        resolve::resolve_channel(api, token, &place.r#ref, cookie)?
    };

    if !a.as_bot {
        let self_id = me.get(api, token, cookie)?.map(|s| s.user_id);
        if gate::is_self_dm_channel(api, token, &channel_id, self_id.as_deref(), cookie) {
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
    if let Some(tt) = &thread_ts {
        if let Ok(mut resp) = api.get(token, "conversations.replies", &[("channel", &channel_id), ("ts", tt), ("limit", "100")], cookie) {
            newlines::repair_messages(&mut resp).map_err(|_| Stop::HandBack)?;
            thread_msgs = js::array(js::get(Some(&resp), "messages")).iter().map(|m| if m.is_object() { m.clone() } else { json!({}) }).collect();
            let last = thread_msgs.last();
            last_text = str_of(last, "text").unwrap_or_default();
            last_user_id = str_of(last, "user");
            last_bot_id = str_of(last, "bot_id");
            last_ts = str_of(last, "ts");
        }
    } else if let Ok(mut resp) = api.get(token, "conversations.history", &[("channel", &channel_id), ("limit", "1")], cookie) {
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
    let mut lookups = Lookups::new(Cache::new(cfg.home().join(".config").join("slack-cli").join("cache.json")));
    let recipient_tz = gate::recipient_tz(api, &mut lookups, token, &channel_id, cookie);
    let self_user = s.as_ref().map(|s| s.user_id.clone()).unwrap_or_default();
    let code = gate::safety_code(&[&channel_id, thread_ts.as_deref().unwrap_or(""), &last_text, &message, &self_user]);

    if a.code.as_deref() != Some(code.as_str()) {
        let dest = gate::dest_label(api, token, &channel_id, &place.r#ref, cookie);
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
        gate::require_code(a.code.as_deref(), &code, &lines, clock.as_deref());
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
        if let Some(lines) = bot_dm_note(api, token, a.target) {
            for line in lines {
                out::err(&line);
            }
        }
    }
    Ok(())
}

/// `args`: the arguments, `@who` included.
pub fn run(args: &[String]) -> ! {
    let rest = identity::split_who(args).1;
    let Some(o) = parse(&rest[1..]) else { out::hand_back() };
    // stdin can be put back for the JavaScript only on Unix.
    if cfg!(not(unix)) && escapes::is_stdin_arg(Some(&o.message), args) {
        out::hand_back();
    }
    let pre = middleware::prelude(args).unwrap_or_else(|s| s.finish());
    let mut argv = json!({ "_": ["send"], "as-bot": o.as_bot, "asBot": o.as_bot });
    if o.as_user {
        argv["as-user"] = Value::Bool(true);
        argv["asUser"] = Value::Bool(true);
    }
    if let Some(w) = &o.workspace {
        argv["workspace"] = Value::from(w.clone());
        argv["w"] = Value::from(w.clone());
    }
    let ready = middleware::run(pre, &mut argv).unwrap_or_else(|s| s.finish());
    let as_bot = argv["as-bot"] == Value::Bool(true);
    let cfg = &ready.cfg;
    let Some(user_token) = ready.token.clone() else { out::hand_back() };
    // ck(argv) as given to a call, and as runSend keeps it (only when truthy).
    let ck = ready.cookie.clone();
    let user_cookie = ck.clone().filter(|c| !c.is_empty());
    let Ok(api) = Api::new(cfg) else { out::hand_back() };
    let fail = |e: Stop| -> ! {
        match e {
            Stop::HandBack => hand_back(),
            Stop::Error(m) => cli::fail(&gate::friendly_slack_error(&m)),
        }
    };

    // The command's own check of --to, before runSend.
    if let Some(to) = o.to.as_deref().filter(|t| !t.is_empty()) {
        if !o.any_thread {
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

    // runSend.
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
        code: o.code.clone().filter(|c| !c.is_empty()),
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
    let send_token = if as_bot {
        let Some(bot) = ready.bot_token.clone() else {
            out::err("Error: --as-bot needs a bot token, but no xoxb- token was found.\n  Set SLACK_BOT_TOKEN=xoxb-... in ~/.config/slack-cli/.env (or your shell).");
            out::exit(1);
        };
        if a.channel_id.is_none() && a.user_id.is_none() && o.target.starts_with('@') {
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

    fn p(args: &[&str]) -> Option<Opts> {
        parse(&args.iter().map(|s| s.to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn shapes() {
        let o = p(&["#general", "hi"]).unwrap();
        assert_eq!((o.target.as_str(), o.message.as_str(), o.mentions, o.code.as_deref()), ("#general", "hi", true, None));
        let o = p(&["#general", "-", "--code", "ab12", "--no-mentions", "--as-bot", "-w", "acme", "--json"]).unwrap();
        assert_eq!((o.message.as_str(), o.code.as_deref(), o.mentions, o.as_bot, o.workspace.as_deref(), o.json), ("", Some("ab12"), false, true, Some("acme"), true));
        let o = p(&["--to=https://acme.slack.com/archives/C1/p1700000000000100", "C1:1700000000.000100", "x", "--any-thread", "--broadcast", "--fix-urls", "--allow-url-adjacent", "--channel-id", "C00000001", "--user-id", "U1", "--as-user", "--mentions"]).unwrap();
        assert!(o.any_thread && o.broadcast && o.fix_urls && o.allow_url_adjacent && o.as_user && o.mentions);
        assert_eq!((o.channel_id.as_deref(), o.user_id.as_deref()), (Some("C00000001"), Some("U1")));
        assert_eq!(p(&["#general", ""]).unwrap().message, "");
        for bad in [
            &[][..], &["#general"], &["#general", "a", "b"], &["-", "x"], &["#g", "-", "-"], &["#g", "x", "--code", "-"], &["#g", "x", "--code"],
            &["#g", "x", "--code="], &["#g", "x", "--mentions", "--no-mentions"], &["#g", "x", "--json", "true"], &["#g", "x", "--no-json"],
            &["#g", "x", "--allowUrlAdjacent"], &["#g", "x", "--help"], &["--", "#g", "x"], &["#g", "x", "-n", "1"], &["#g", "\u{0}-"],
        ] {
            assert_eq!(p(bad), None, "{bad:?}");
        }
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
