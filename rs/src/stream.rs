//! `slack stream` (ts/cli.ts's handler, ts/stream.ts runStream): every new
//! message the identity can see that matches `--grep`, one line each (or
//! JSON), across its channels and their threads, resumable from a state
//! file of per-channel cursors.
//!
//! Polling is the fallback, paced by a token bucket (`--calls-per-min`) and
//! spreading each channel's full thread-window read over `--thread-scan`;
//! the relay (SLACK_RELAY_URL / SLACK_RELAY_TOKEN, rs/src/relay.rs) rings
//! doorbells on a thread of its own, which the loop here reads one message
//! for each, polling rarely (`--reconcile`) while it is up. `--once` scans
//! once and exits 0 (matches), 2 (none) or 3 (failure); otherwise SIGINT or
//! SIGTERM ends it with 0, the state saved. `--inbox` writes each match into
//! the inbox/ of every scope subscribing its thread (rs/src/inbox.rs).
//!
//! `--grep` runs as JavaScriptCore runs a RegExp without `u` (rs/src/jsgrep.rs),
//! and one it refuses is refused in its words. A delay past setTimeout's
//! range is warned about in bun's (realtime::warn_timer). On Windows,
//! Ctrl+C (or Ctrl+Break) is the SIGINT and the console closing the SIGTERM
//! (rs/src/realtime.rs).

use crate::api::{self, Api, AuthScopes};
use crate::inbox::{self, Incoming};
use crate::jsgrep::Grep;
use crate::middleware::Ready;
use crate::realtime::{self, js_round, now_ms, phi_delay};
use crate::relay::{self, Cursor, Event, Failed, Subscriber};
use crate::tail::parse_since;
use crate::yaml::Js;
use crate::yargs::Argv;
use crate::{cli, conversations, js, out, resolve, settings, target};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::Arc;

/// Where the real-time setup is documented.
const RELAY_DOCS: &str = "https://github.com/snomiao/slack-hub/blob/main/worker/README.md";
/// Relay bells handled per turn of the loop before the poll gets a look in.
const MAX_DRAIN: usize = 25;
/// Bells queued beyond this are dropped in favour of a catch-up poll.
const MAX_QUEUED_BELLS: usize = 2000;
/// Reads of a bell's message before giving up on it.
const BELL_TRIES: f64 = 8.0;
/// How long a thread a --replies-to id posted in keeps counting.
const JOINED_TTL_SEC: f64 = 30.0 * 86400.0;
/// Calls let through at once before pacing starts.
const PACE_BURST: f64 = 10.0;
const FATAL: [&str; 6] = ["invalid_auth", "not_authed", "token_revoked", "token_expired", "account_inactive", "no_permission"];
const CHANNEL: [&str; 4] = ["channel_not_found", "not_in_channel", "missing_scope", "is_archived"];
const SKIP_SUBTYPES: [&str; 6] = ["message_changed", "message_deleted", "channel_join", "channel_leave", "group_join", "group_leave"];

// ─────────────────────────────── small things ───────────────────────────────

/// What stops a step: a StreamFatal, a RateLimitError, any other Error,
/// or something only the JavaScript can answer.
enum E {
    Fatal(String),
    RateLimit(f64, String),
    Other(String),
    HandBack,
}

impl E {
    fn text(&self) -> String {
        match self {
            E::Fatal(m) | E::Other(m) | E::RateLimit(_, m) => m.clone(),
            E::HandBack => String::new(),
        }
    }
}

impl From<api::Fail> for E {
    fn from(f: api::Fail) -> E {
        match f {
            api::Fail::HandBack => E::HandBack,
            api::Fail::RateLimit { retry_after, .. } => E::RateLimit(retry_after, f.message()),
            api::Fail::Error(m) => E::Other(m),
        }
    }
}

fn classify(m: &str) -> &'static str {
    if FATAL.iter().any(|c| m.contains(c)) {
        "fatal"
    } else if CHANNEL.iter().any(|c| m.contains(c)) {
        "channel"
    } else {
        "transient"
    }
}

/// `typeof v === "string" ? v : ""`.
fn str_of<'a>(m: &'a Value, k: &str) -> &'a str {
    js::get(Some(m), k).and_then(Value::as_str).unwrap_or("")
}

/// `Number(v) || 0`.
fn num_v(v: Option<&Value>) -> f64 {
    let n = js::to_number(v);
    if n.is_nan() {
        0.0
    } else {
        n
    }
}

fn num(s: &str) -> f64 {
    let n = js::string_to_number(s);
    if n.is_nan() {
        0.0
    } else {
        n
    }
}

/// `sec.toFixed(6)`.
fn fmt(sec: f64) -> String {
    js::to_fixed(sec, 6)
}

/// `Math.round(x)` as a template literal writes it.
fn round_text(x: f64) -> String {
    js::num_to_string(js_round(x))
}

/// `process.stderr.write(line + "\n")`.
fn err(line: &str) {
    out::err_plain(line);
}

/// ts/stream.ts matchText: the text and every legacy attachment's.
fn match_text(m: &Value) -> String {
    let mut parts = vec![str_of(m, "text").to_string()];
    for a in js::array(js::get(Some(m), "attachments")) {
        if a.is_object() {
            parts.extend([str_of(a, "pretext"), str_of(a, "text"), str_of(a, "fallback")].map(str::to_string));
        }
    }
    parts.into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join("\n")
}

/// ts/stream.ts permalink.
fn permalink(team_url: &str, channel: &str, ts: &str, thread_ts: Option<&str>) -> String {
    let base = if team_url.ends_with('/') { team_url.to_string() } else { format!("{team_url}/") };
    let p = format!("{base}archives/{channel}/p{}", ts.replacen('.', "", 1));
    match thread_ts {
        Some(t) if t != ts => format!("{p}?thread_ts={t}&cid={channel}"),
        _ => p,
    }
}

/// `new Date(sec * 1000).toISOString()` without its fraction (a year
/// past 9999 or before 0 as `+YYYYYY` / `-YYYYYY`); `None` where it throws
/// (`RangeError: Invalid Date`).
fn iso_seconds(sec: f64) -> Option<String> {
    let t = crate::msgfmt::utc(sec * 1000.0)?;
    let year = if (0..=9999).contains(&t.year) {
        format!("{:04}", t.year)
    } else {
        format!("{}{:06}", if t.year < 0 { '-' } else { '+' }, t.year.abs())
    };
    Some(format!("{year}-{:02}-{:02}T{:02}:{:02}:{:02}Z", t.month, t.day, t.hour, t.minute, t.second))
}

/// ts/stream.ts humanLine; its RangeError where the ts is past what a Date
/// holds.
fn human_line(rec: &Value) -> Result<String, E> {
    let ts = str_of(rec, "ts");
    let when = iso_seconds(num(ts)).ok_or_else(|| E::Other("Invalid Date".into()))?;
    let mark = if str_of(rec, "type") == "reply" { "↳ " } else { "" };
    let name = |o: &str| js::to_string(js::get(js::get(Some(rec), o), "name"));
    let body = str_of(rec, "text").split('\n').collect::<Vec<_>>().join("\n    ");
    Ok(format!("{when}  {}  {mark}@{}: {body}\n    {}", name("channel"), name("user"), str_of(rec, "permalink")))
}

/// JavaScriptCore's `RegExp.prototype.source`: `/` escaped outside a class,
/// line terminators written as escapes, `(?:)` for an empty pattern.
fn regexp_source(p: &str) -> String {
    if p.is_empty() {
        return "(?:)".into();
    }
    let mut out = String::new();
    let (mut esc, mut class) = (false, false);
    for c in p.chars() {
        if !esc {
            if class {
                if c == ']' {
                    class = false;
                }
            } else if c == '/' {
                out.push('\\');
            } else if c == '[' {
                class = true;
            }
        }
        let term = match c {
            '\n' => Some("n"),
            '\r' => Some("r"),
            '\u{2028}' => Some("u2028"),
            '\u{2029}' => Some("u2029"),
            _ => None,
        };
        match term {
            Some(t) => {
                if !esc {
                    out.push('\\');
                }
                out.push_str(t);
            }
            None => out.push(c),
        }
        esc = !esc && c == '\\';
    }
    out
}

/// `new RegExp(pattern, flags)` (flags "" or "i"), or the message it throws.
fn grep_regex(pattern: &str, flags: &str) -> Result<Grep, String> {
    Grep::new(pattern, flags.contains('i'))
}

/// `[...strings].sort()`: by UTF-16 code units.
fn js_sorted(mut v: Vec<String>) -> Vec<String> {
    v.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
    v
}

/// `obj[key] ??= {}` on a state object, and that object.
fn obj_entry<'a>(o: &'a mut Map<String, Value>, key: &str) -> &'a mut Map<String, Value> {
    if !matches!(o.get(key), Some(Value::Object(_))) {
        o.insert(key.into(), Value::Object(Map::new()));
    }
    match o.get_mut(key) {
        Some(Value::Object(m)) => m,
        _ => unreachable!("just made"),
    }
}

// ─────────────────────────────── the Slack side ───────────────────────────────

#[derive(Clone)]
struct ChannelRef {
    id: String,
    name: String,
    is_im: bool,
    is_mpim: bool,
    user: Option<String>,
}

struct Page {
    messages: Vec<Value>,
    next: Option<String>,
}

/// ts/stream.ts page.
fn page(resp: &Value) -> Page {
    let messages = js::array(js::get(Some(resp), "messages")).iter().filter(|m| m.is_object()).cloned().collect();
    let next = match (js::get(Some(resp), "has_more"), js::get(js::get(Some(resp), "response_metadata"), "next_cursor")) {
        (Some(Value::Bool(true)), Some(Value::String(c))) if !c.is_empty() => Some(c.clone()),
        _ => None,
    };
    Page { messages, next }
}

/// ts/stream.ts webClient, paced (ts/stream.ts paced: a GCRA bucket on
/// history and replies).
struct Client<'a> {
    api: &'a Api<'a>,
    token: String,
    cookie: Option<String>,
    gap: Option<f64>,
    tat: f64,
}

impl Client<'_> {
    fn pace(&mut self) {
        let Some(gap) = self.gap else { return };
        let now = now_ms();
        self.tat = self.tat.max(now);
        let wait = self.tat - now - (PACE_BURST - 1.0) * gap;
        self.tat += gap;
        if wait > 0.0 {
            realtime::sleep(wait);
        }
    }

    /// ts/slack.ts userConversations.
    fn user_conversations(&self, types: &str) -> Result<Vec<Value>, E> {
        let mut out = Vec::new();
        let mut cursor = String::new();
        loop {
            let mut params = vec![("limit", "200"), ("types", types), ("exclude_archived", "true")];
            if !cursor.is_empty() {
                params.push(("cursor", &cursor));
            }
            let resp = self.api.get(&self.token, "users.conversations", &params, self.cookie.as_deref())?;
            match js::coalesce(js::get(Some(&resp), "channels"), None) {
                None => {}
                Some(Value::Array(a)) => out.extend(a.iter().cloned()),
                // `out.push(...channels)`: a string's characters, which
                // have no id (so no channel); anything else cannot be spread.
                Some(Value::String(_)) => {}
                Some(_) => return Err(E::Other("Spread syntax requires ...iterable[Symbol.iterator] to be a function".into())),
            }
            let next = js::coalesce(js::get(js::get(Some(&resp), "response_metadata"), "next_cursor"), None);
            cursor = match next {
                None => String::new(),
                Some(Value::String(s)) => s.clone(),
                Some(v) if !js::truthy(Some(v)) => String::new(),
                // Sent as URLSearchParams writes it.
                Some(v) => js::to_string(Some(v)),
            };
            if cursor.is_empty() {
                return Ok(out);
            }
        }
    }

    fn list_channels(&self, only: Option<&[String]>) -> Result<Vec<ChannelRef>, E> {
        let raw: Vec<Value> = match only {
            Some(ids) => {
                let mut raw = Vec::new();
                for id in ids {
                    let r = self.api.get(&self.token, "conversations.info", &[("channel", id)], self.cookie.as_deref())?;
                    let ch = js::get(Some(&r), "channel");
                    // A public channel the identity is not in is left out.
                    if js::truthy(ch) && js::get(ch, "is_member") != Some(&Value::Bool(false)) {
                        raw.push(ch.cloned().unwrap_or(Value::Null));
                    }
                }
                raw
            }
            None => match self.user_conversations("public_channel,private_channel,im,mpim") {
                Ok(r) => r,
                Err(e) if matches!(e, E::HandBack) || !e.text().contains("missing_scope") => return Err(e),
                Err(_) => {
                    // One missing *:read scope fails the whole call: type by type.
                    let mut raw = Vec::new();
                    let mut skipped = Vec::new();
                    for t in ["public_channel", "private_channel", "im", "mpim"] {
                        match self.user_conversations(t) {
                            Ok(r) => raw.extend(r),
                            Err(e) if matches!(e, E::HandBack) || !e.text().contains("missing_scope") => return Err(e),
                            Err(_) => skipped.push(t),
                        }
                    }
                    err(&format!("slack stream: no scope to list {} — watching the rest", skipped.join(", ")));
                    raw
                }
            },
        };
        Ok(raw
            .iter()
            .filter_map(|c| {
                let id = js::get(Some(c), "id")?.as_str()?.to_string();
                let is_im = js::get(Some(c), "is_im") == Some(&Value::Bool(true));
                let name = str_of(c, "name");
                Some(ChannelRef {
                    name: if name.is_empty() { id.clone() } else { name.to_string() },
                    is_mpim: js::get(Some(c), "is_mpim") == Some(&Value::Bool(true)),
                    user: if is_im { js::get(Some(c), "user").and_then(Value::as_str).map(str::to_string) } else { None },
                    is_im,
                    id,
                })
            })
            .collect())
    }

    fn history(&mut self, channel: &str, oldest: &str, cursor: Option<&str>) -> Result<Page, E> {
        self.pace();
        Ok(page(&conversations::history_page(self.api, &self.token, channel, "200", Some(oldest), cursor, self.cookie.as_deref())?))
    }

    fn replies(&mut self, channel: &str, ts: &str, oldest: &str, cursor: Option<&str>) -> Result<Page, E> {
        self.pace();
        Ok(page(&conversations::replies_after(self.api, &self.token, channel, ts, oldest, cursor, self.cookie.as_deref())?))
    }

    /// ts/slack.ts userName: display name, real name, handle, else the id.
    fn user_name(&self, id: &str) -> Value {
        let Ok(resp) = self.api.get(&self.token, "users.info", &[("user", id)], self.cookie.as_deref()) else { return json!(id) };
        let user = js::get(Some(&resp), "user");
        if let Some(Value::String(d)) = js::get(js::get(user, "profile"), "display_name") {
            if !d.is_empty() {
                return json!(d);
            }
        }
        js::coalesce(js::coalesce(js::get(user, "real_name"), js::get(user, "name")), None).cloned().unwrap_or_else(|| json!(id))
    }
}

// ─────────────────────────────── options ───────────────────────────────

struct Opts {
    grep: Grep,
    replies_to: Option<HashSet<String>>,
    channels: Option<Vec<String>>,
    thread_ts: Option<String>,
    threads_file: Option<String>,
    self_users: HashSet<String>,
    self_bots: HashSet<String>,
    json: bool,
    reactions: bool,
    inbox: Option<Vec<String>>,
    once: bool,
    since_sec: Option<f64>,
    interval_ms: f64,
    thread_window_sec: f64,
    state_path: String,
    team_url: String,
    identity: String,
    relay: Option<RelayOpts>,
    thread_scan_sec: f64,
    poll_reason: Option<String>,
}

struct RelayOpts {
    url: String,
    /// Moved to the relay's thread when it starts.
    subscriber: Option<Subscriber>,
    reconcile_ms: f64,
}

// ─────────────────────────────── the handler ───────────────────────────────

/// The setup's end: a message and an exit code (or a hand-back a helper
/// of another module asked for).
enum Stop {
    HandBack,
    Exit(String, i32),
}

/// An array option (`--channel`, `--replies-to`): its entries as
/// template literals write them; `None` when it is not given or empty.
fn strings(argv: &Argv, key: &str) -> Option<Vec<String>> {
    match argv.get(key) {
        None | Some(Value::Null) => None,
        Some(Value::Array(a)) if a.is_empty() => None,
        Some(Value::Array(a)) => Some(a.iter().map(|v| js::to_string(Some(v))).collect()),
        Some(v) => Some(vec![js::to_string(Some(v))]),
    }
}

/// A string option as the handler uses it in a template literal or a
/// RegExp: `String(argv[key])` (an array when it is given twice: `a,b`).
fn text(argv: &Argv, key: &str) -> Option<String> {
    match argv.get(key) {
        None | Some(Value::Null) => None,
        Some(v) => Some(js::to_string(Some(v))),
    }
}

/// `parseDuration(argv[key])` (ts/tail.ts parseSince): an option given
/// twice is an array, which has no `match`.
fn duration(argv: &Argv, key: &str) -> Option<Result<f64, String>> {
    match argv.get(key) {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(parse_since(s)),
        Some(_) => Some(Err(crate::tail::NO_MATCH.into())),
    }
}


/// AuthScopes' fields a stream uses, as template literals write them.
struct Me {
    user_id: String,
    user: String,
    bot_id: String,
    url: String,
}

fn me_of(a: &AuthScopes) -> Me {
    let s = |v: &Value| js::to_string(Some(v));
    Me { user_id: s(&a.user_id), user: s(&a.user), bot_id: s(&a.bot_id), url: s(&a.url) }
}

/// `<base>/slack-hub`, or `<base>/slack-term` when only that one exists.
fn named_dir(base: &str) -> String {
    let new = settings::join(base, "slack-hub");
    let old = settings::join(base, "slack-term");
    if !std::path::Path::new(&new).exists() && std::path::Path::new(&old).exists() {
        old
    } else {
        new
    }
}

pub fn run(ready: &Ready, argv: &Argv) -> ! {
    let Ok(mut api) = Api::new(&ready.cfg) else { out::hand_back() };
    match setup(ready, argv, &api) {
        Err(Stop::HandBack) => out::hand_back(),
        Err(Stop::Exit(m, code)) => {
            out::err(&m);
            out::exit(code)
        }
        Ok((opts, token, cookie)) => {
            realtime::catch(&[realtime::SIGINT, realtime::SIGTERM], None);
            // The stream schedules around Retry-After itself.
            api.set_rate_limit_wait(0.0);
            let client = Client { api: &api, token, cookie, gap: None, tat: f64::NEG_INFINITY };
            let code = Stream::new(&ready.cfg, client, opts, argv).run();
            out::exit(code)
        }
    }
}

/// `slack watch <target>` (ts/cli.ts's handler): follow one Slack thread or
/// existing DM via runStream.
pub fn watch(ready: &Ready, argv: &Argv) -> ! {
    let Ok(mut api) = Api::new(&ready.cfg) else { out::hand_back() };
    match watch_setup(ready, argv, &api) {
        Err(Stop::HandBack) => out::hand_back(),
        Err(Stop::Exit(m, code)) => {
            out::err(&m);
            out::exit(code)
        }
        Ok((opts, token, cookie)) => {
            realtime::catch(&[realtime::SIGINT, realtime::SIGTERM], None);
            api.set_rate_limit_wait(0.0);
            let client = Client { api: &api, token, cookie, gap: None, tat: f64::NEG_INFINITY };
            let code = Stream::new(&ready.cfg, client, opts, argv).run();
            out::exit(code)
        }
    }
}

fn watch_setup(ready: &Ready, argv: &Argv, api: &Api) -> Result<(Opts, String, Option<String>), Stop> {
    let filter = text(argv, "filter").unwrap_or_default();
    let re = grep_regex(&filter, "").map_err(|e| Stop::Exit(e, 1))?;
    let since_sec = duration(argv, "since").transpose().map_err(|e| Stop::Exit(e, 1))?;
    // The middleware resolved one: watch is not among the commands it lets
    // run without a token.
    let token = ready.token.clone().unwrap_or_default();
    ready.tok();
    let cookie = ready.cookie.clone();
    let target_arg = text(argv, "target").unwrap_or_default();
    let parsed = match target::parse_target_thread(&ready.cfg, &target_arg, true) {
        Ok(Ok(r)) => r,
        Ok(Err(e)) => return Err(Stop::Exit(e, 1)),
        Err(_) => return Err(Stop::HandBack),
    };
    let thread_ts = parsed.ts.filter(|s| !s.is_empty());
    let channel = match resolve::resolve_channel_existing_dm(api, &token, &parsed.r#ref, cookie.as_deref()) {
        Ok(id) => id,
        Err(api::Fail::HandBack) => return Err(Stop::HandBack),
        Err(e) => return Err(Stop::Exit(e.message(), 1)),
    };
    if thread_ts.is_none() && !channel.starts_with('D') && !channel.starts_with('G') {
        return Err(Stop::Exit("watch requires a thread permalink or an existing DM".into(), 1));
    }
    if thread_ts.is_none() {
        let probe = Client { api, token: token.clone(), cookie: cookie.clone(), gap: None, tat: f64::NEG_INFINITY };
        let listed = match probe.list_channels(Some(std::slice::from_ref(&channel))) {
            Ok(ch) => ch,
            Err(E::HandBack) => return Err(Stop::HandBack),
            Err(e) => return Err(Stop::Exit(e.text(), 1)),
        };
        if !listed.iter().any(|c| c.is_im || c.is_mpim) {
            return Err(Stop::Exit("watch requires a thread permalink or an existing DM".into(), 1));
        }
    }
    let me = match api.auth_scopes(&token, cookie.as_deref()) {
        Ok(a) => me_of(&a),
        Err(api::Fail::HandBack) => return Err(Stop::HandBack),
        Err(e) => return Err(Stop::Exit(e.message(), 1)),
    };
    let key = vec![json!(me.url), json!(me.user_id), json!(channel), json!(thread_ts), json!(regexp_source(&filter))];
    let digest = ring::digest::digest(&ring::digest::SHA256, js::stringify(&Value::Array(key)).as_bytes());
    let hex: String = digest.as_ref().iter().map(|b| format!("{b:02x}")).collect();
    let env = |k: &str| ready.cfg.env.get(k).map(str::to_string);
    let state_home = match env("XDG_STATE_HOME").filter(|s| !s.is_empty()) {
        Some(s) => s,
        None => settings::join(&settings::join(&ready.cfg.homedir().to_string_lossy(), ".local"), "state"),
    };
    let state_path = settings::join(&settings::join(&named_dir(&state_home), "watch"), &format!("{}.json", &hex[..16]));
    let once = cli::flag(argv, "once");
    // `argv.format === "jsonl"`: given twice (an array), it is not.
    let format = argv.get("format").and_then(Value::as_str).unwrap_or_default().to_string();
    let relay_url = env("SLACK_RELAY_URL").filter(|s| !s.is_empty());
    let relay_token = env("SLACK_RELAY_TOKEN").filter(|s| !s.is_empty());
    let relay = match (&relay_url, &relay_token) {
        (Some(u), Some(t)) if !once => {
            Some(RelayOpts { url: u.clone(), subscriber: Some(Subscriber::new(u, t, relay::transport(env("SLACK_RELAY_TRANSPORT").as_deref()))), reconcile_ms: 300_000.0 })
        }
        _ => None,
    };
    let self_users: HashSet<String> = [me.user_id.clone()].into_iter().filter(|s| !s.is_empty()).collect();
    let self_bots: HashSet<String> = [me.bot_id.clone()].into_iter().filter(|s| !s.is_empty()).collect();
    Ok((
        Opts {
            grep: re,
            replies_to: None,
            channels: Some(vec![channel]),
            thread_ts,
            threads_file: None,
            self_users,
            self_bots,
            json: format == "jsonl",
            reactions: false,
            inbox: None,
            once,
            since_sec,
            interval_ms: 45_000.0,
            thread_window_sec: 3.0 * 86400.0,
            state_path,
            team_url: me.url,
            identity: me.user_id,
            poll_reason: None,
            relay,
            thread_scan_sec: 180.0,
        },
        token,
        cookie,
    ))
}

/// The handler up to runStream: options, identity, `--replies-to`,
/// `--channel`, the state file's name, the relay.
fn setup(ready: &Ready, argv: &Argv, api: &Api) -> Result<(Opts, String, Option<String>), Stop> {
    let grep = text(argv, "grep").unwrap_or_default();
    let ignore_case = cli::flag(argv, "ignore-case");
    let flags = if ignore_case { "i" } else { "" };
    let fail = |e: String| Stop::Exit(format!("slack stream: {e}"), 1);
    let re = grep_regex(&grep, flags).map_err(fail)?;
    // Each has a default (yargs gives it when the option is not there).
    let dur = |key: &str, default: f64| -> Result<f64, Stop> { duration(argv, key).unwrap_or(Ok(default)).map_err(fail) };
    let interval_ms = dur("interval", 45.0)? * 1000.0;
    let window_sec = dur("thread-window", 3.0 * 86400.0)?;
    let thread_scan_sec = dur("thread-scan", 180.0)?;
    let since_sec = duration(argv, "since").transpose().map_err(fail)?;
    let reconcile_ms = dur("reconcile", 300.0)? * 1000.0;
    let state_arg = text(argv, "state");
    let json_out = cli::flag(argv, "json");
    let once = cli::flag(argv, "once");
    let use_relay = cli::flag(argv, "relay");

    let env = |k: &str| ready.cfg.env.get(k).map(str::to_string);
    let bot = env("SLACK_BOT_TOKEN").filter(|t| t.starts_with("xoxb-"));
    let as_user = argv.get("as-user") == Some(&Value::Bool(true)) || bot.is_none();
    let (token, cookie) = if as_user { (ready.token.clone().unwrap_or_default(), ready.cookie.clone()) } else { (bot.clone().unwrap_or_default(), None) };
    if as_user {
        ready.tok();
    }
    if bot.is_none() && argv.get("as-user") != Some(&Value::Bool(true)) {
        out::err("slack stream: no bot token (SLACK_BOT_TOKEN) — streaming as the USER identity, which includes its DMs.");
    }
    let me = match api.auth_scopes(&token, cookie.as_deref()) {
        Ok(a) => me_of(&a),
        Err(api::Fail::HandBack) => return Err(Stop::HandBack),
        Err(e) => return Err(Stop::Exit(format!("slack stream: fatal: {}", e.message()), 3)),
    };
    let mut self_users: HashSet<String> = [me.user_id.clone()].into_iter().filter(|s| !s.is_empty()).collect();
    let mut self_bots: HashSet<String> = [me.bot_id.clone()].into_iter().filter(|s| !s.is_empty()).collect();
    if let (true, Some(b)) = (as_user, &bot) {
        match api.auth_scopes(b, None) {
            Ok(a) => {
                let b = me_of(&a);
                if !b.user_id.is_empty() {
                    self_users.insert(b.user_id);
                }
                if !b.bot_id.is_empty() {
                    self_bots.insert(b.bot_id);
                }
            }
            Err(api::Fail::HandBack) => return Err(Stop::HandBack),
            Err(_) => {}
        }
    }
    let replies_arg = strings(argv, "replies-to");
    let mut replies_to = None;
    if let Some(list) = &replies_arg {
        let mut set = HashSet::new();
        for r in list {
            if r == "self" {
                for id in [&me.user_id, &me.bot_id] {
                    if !id.is_empty() {
                        set.insert(id.clone());
                    }
                }
                continue;
            }
            let b = r.as_bytes();
            let ok = b.len() >= 3 && matches!(b[0], b'U' | b'W' | b'B') && b[1..].iter().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit());
            if !ok {
                return Err(Stop::Exit(format!("slack stream: --replies-to: \"{r}\" is not a user or bot id (U…/W…/B…) or \"self\""), 1));
            }
            set.insert(r.clone());
            if r.starts_with('B') {
                match api.get(&token, "bots.info", &[("bot", r)], cookie.as_deref()) {
                    Ok(resp) => match js::coalesce(js::get(js::get(Some(&resp), "bot"), "user_id"), None) {
                        Some(Value::String(u)) if !u.is_empty() => {
                            set.insert(u.clone());
                        }
                        // `if (uid)`: anything else truthy is added, and as
                        // no message's user is ever it, matches nothing.
                        _ => {}
                    },
                    Err(api::Fail::HandBack) => return Err(Stop::HandBack),
                    Err(e) => out::err(&format!(
                        "slack stream: --replies-to {r}: cannot resolve its bot user id ({}); threads where it shows as a user id are missed",
                        e.message()
                    )),
                }
            }
        }
        replies_to = Some(set);
    }
    let mut channels = None;
    if let Some(list) = strings(argv, "channel") {
        let mut ids = Vec::new();
        for c in &list {
            match resolve::resolve_channel(api, &token, c, cookie.as_deref()) {
                Ok(id) => ids.push(id),
                Err(api::Fail::HandBack) => return Err(Stop::HandBack),
                Err(e) => return Err(Stop::Exit(format!("slack stream: --channel: {}", e.message()), 1)),
            }
        }
        channels = Some(ids);
    }
    let mut key = vec![json!(me.url), json!(me.user_id), json!(regexp_source(&grep)), json!(flags), json!(js_sorted(channels.clone().unwrap_or_default()))];
    if let Some(r) = &replies_arg {
        key.push(json!(js_sorted(r.clone())));
    }
    let digest = ring::digest::digest(&ring::digest::SHA256, js::stringify(&Value::Array(key)).as_bytes());
    let hex: String = digest.as_ref().iter().map(|b| format!("{b:02x}")).collect();
    let state_home = match env("XDG_STATE_HOME").filter(|s| !s.is_empty()) {
        Some(s) => s,
        None => settings::join(&settings::join(&ready.cfg.homedir().to_string_lossy(), ".local"), "state"),
    };
    let state_path = state_arg.unwrap_or_else(|| settings::join(&settings::join(&named_dir(&state_home), "stream"), &format!("{}.json", &hex[..16])));
    out::err(&format!("slack stream: as {} @{} ({}); state {state_path}", if as_user { "user" } else { "bot" }, me.user, me.user_id));
    let relay_url = env("SLACK_RELAY_URL").filter(|s| !s.is_empty());
    let relay_token = env("SLACK_RELAY_TOKEN").filter(|s| !s.is_empty());
    let relay = match (&relay_url, &relay_token) {
        (Some(u), Some(t)) if use_relay && !as_user && !once => {
            Some(RelayOpts { url: u.clone(), subscriber: Some(Subscriber::new(u, t, relay::transport(env("SLACK_RELAY_TRANSPORT").as_deref()))), reconcile_ms })
        }
        _ => None,
    };
    if use_relay && as_user && relay_url.is_some() {
        out::err("slack stream: relay not used with --as-user (it only sees the bot's channels)");
    }
    let poll_reason = if !use_relay {
        "--no-relay"
    } else if as_user {
        if relay_url.is_some() {
            "--as-user: the relay only rings for the bot's channels"
        } else {
            "streaming as the user; the relay serves the bot identity"
        }
    } else {
        "SLACK_RELAY_URL / SLACK_RELAY_TOKEN not set"
    };
    let inbox = cli::flag(argv, "inbox").then(|| [Some(token.clone()), cookie.clone(), env("SLACK_RELAY_TOKEN")].into_iter().flatten().filter(|v| !v.is_empty()).collect());
    Ok((
        Opts {
            grep: re,
            replies_to,
            channels,
            thread_ts: None,
            threads_file: text(argv, "threads-file"),
            self_users,
            self_bots,
            json: json_out,
            reactions: cli::flag(argv, "reactions"),
            inbox,
            once,
            since_sec,
            interval_ms,
            thread_window_sec: window_sec,
            state_path,
            team_url: me.url,
            identity: me.user_id,
            poll_reason: if relay.is_some() { None } else { Some(poll_reason.to_string()) },
            relay,
            thread_scan_sec,
        },
        token,
        cookie,
    ))
}

// ─────────────────────────────── the stream ───────────────────────────────

/// A relay bell waiting to be read (ts/stream.ts Pending).
struct Pending {
    seq: f64,
    bell: Value,
    tries: f64,
    due_ms: f64,
    fails: f64,
}

/// What the relay's thread tells the loop.
enum Msg {
    Hello(Value),
    Bell(f64, Value),
    Live(bool, String),
    Backlog,
    Disabled(String),
}

struct Stream<'a> {
    cfg: &'a crate::config::Config,
    client: Client<'a>,
    opts: Opts,
    state: Map<String, Value>,
    names: HashMap<String, Value>,
    matches: usize,
    not_joined: Option<HashMap<String, f64>>,
    channels: Vec<ChannelRef>,
    skipped: HashSet<String>,
    run_start_sec: f64,
    last_refresh_sec: f64,
    cycle: u64,
    cooldown_until: f64,
    // the relay's bus
    queue: Vec<Pending>,
    retry: Vec<Pending>,
    handled: f64,
    live: Option<bool>,
    full: bool,
    rung: bool,
    rx: Option<mpsc::Receiver<Msg>>,
    /// Bells pushed by the relay's thread and not resolved yet.
    pending: Arc<AtomicUsize>,
    bells_failing: bool,
    lock: Option<String>,
}

impl<'a> Stream<'a> {
    fn new(cfg: &'a crate::config::Config, mut client: Client<'a>, opts: Opts, argv: &Argv) -> Stream<'a> {
        let calls_per_min = argv.get("calls-per-min").and_then(Value::as_f64).unwrap_or(40.0);
        client.gap = (calls_per_min > 0.0).then(|| 60_000.0 / calls_per_min);
        Stream {
            cfg,
            client,
            opts,
            state: Map::new(),
            names: HashMap::new(),
            matches: 0,
            not_joined: None,
            channels: Vec::new(),
            skipped: HashSet::new(),
            run_start_sec: 0.0,
            last_refresh_sec: 0.0,
            cycle: 0,
            cooldown_until: 0.0,
            queue: Vec::new(),
            retry: Vec::new(),
            handled: 0.0,
            live: None,
            full: false,
            rung: false,
            rx: None,
            pending: Arc::new(AtomicUsize::new(0)),
            bells_failing: false,
            lock: None,
        }
    }

    fn aborted(&self) -> bool {
        realtime::stopped().is_some()
    }

    // ── the state file ──

    fn save(&self) -> Result<(), E> {
        let path = &self.opts.state_path;
        mkdir_p(&dirname(path))?;
        let tmp = format!("{path}.tmp-{}", std::process::id());
        std::fs::write(&tmp, js::stringify(&Value::Object(self.state.clone()))).map_err(|e| fs_error(&e, "open", &tmp))?;
        std::fs::rename(&tmp, path).map_err(|e| E::Other(format!("{} '{tmp}' -> '{path}'", crate::profiles_write::fs_message(&e, "rename", None))))
    }

    /// ts/stream.ts loadState.
    fn load(&self) -> Result<Map<String, Value>, E> {
        let path = &self.opts.state_path;
        let fresh = || {
            let mut m = Map::new();
            m.insert("version".into(), json!(1));
            m.insert("identity".into(), json!(self.opts.identity));
            m.insert("channels".into(), json!({}));
            m
        };
        if !std::path::Path::new(path).exists() {
            return Ok(fresh());
        }
        let unreadable = |why: String| E::Fatal(format!("state file {path} is unreadable ({why}); move it aside to start fresh"));
        let bytes = match std::fs::read(path) {
            Ok(b) => b,
            // readFileSync: a folder fails on the read, anything else on the open.
            Err(e) if std::path::Path::new(path).is_dir() => return Err(unreadable(crate::profiles_write::fs_message(&e, "read", None))),
            Err(e) => return Err(unreadable(crate::profiles_write::fs_message(&e, "open", Some(std::path::Path::new(path))))),
        };
        // readFileSync(path, "utf8") puts U+FFFD for what is not UTF-8.
        let text = String::from_utf8_lossy(&bytes);
        let parsed = match js::json_parse(&text) {
            Ok(Some(v)) => v,
            // JSON.parse's complaint, as JavaScriptCore words the common
            // cases (relay::json_error).
            Ok(None) => return Err(unreadable(relay::json_error(&text))),
            // JSON serde_json does not read (a number past f64, a lone
            // surrogate): JavaScript reads it, but no state this program
            // writes holds such a thing.
            Err(()) => return Err(unreadable("JSON Parse error: Unable to parse JSON string".into())),
        };
        let shape_ok = (|| {
            let o = parsed.as_object()?;
            if js::to_number(o.get("version")) != 1.0 || !matches!(o.get("version"), Some(Value::Number(_))) {
                return None;
            }
            let channels = o.get("channels")?.as_object()?;
            channels
                .values()
                .all(|c| c.get("since").is_some_and(Value::is_string) && c.get("cursor").is_some_and(Value::is_string) && c.get("threads").is_some_and(Value::is_object))
                .then_some(())
        })()
        .is_some();
        if !shape_ok {
            // Channels as an array pass the TypeScript's check (an array is
            // an object), whose cursors then never reach the file: refused
            // here as any other shape.
            return Err(E::Fatal(format!("state file {path} is not a slack stream state; move it aside to start fresh")));
        }
        if parsed.get("identity") != Some(&json!(self.opts.identity)) {
            return Err(E::Fatal(format!("state file {path} belongs to identity {}, not {}; pass a different --state", js::to_string(parsed.get("identity")), self.opts.identity)));
        }
        // Fields the code below reads, in a shape no stream writes: dropped,
        // as if they were not there.
        let mut o = parsed.as_object().cloned().unwrap_or_default();
        for k in ["seen", "joined", "relay"] {
            if o.get(k).is_some_and(|v| !v.is_object()) {
                o.shift_remove(k);
            }
        }
        Ok(o)
    }

    /// ts/stream.ts acquireLock.
    fn acquire_lock(&mut self) -> Result<(), E> {
        let path = &self.opts.state_path;
        let lock = format!("{path}.lock");
        mkdir_p(&dirname(&lock))?;
        let pid = std::process::id().to_string();
        let create = || std::fs::OpenOptions::new().write(true).create_new(true).open(&lock).and_then(|mut f| std::io::Write::write_all(&mut f, pid.as_bytes()));
        if create().is_err() {
            let text = match std::fs::read(&lock) {
                Ok(b) => String::from_utf8_lossy(&b).into_owned(),
                Err(e) if std::path::Path::new(&lock).is_dir() => return Err(E::Other(crate::profiles_write::fs_message(&e, "read", None))),
                Err(e) => return Err(fs_error(&e, "open", &lock)),
            };
            let other = js::string_to_number(js::trim(&text));
            if other != 0.0 && !other.is_nan() && pid_alive(other) {
                return Err(E::Fatal(format!("another slack stream (pid {}) already uses {path}", js::num_to_string(other))));
            }
            std::fs::remove_file(&lock).map_err(|e| fs_error(&e, "unlink", &lock))?;
            create().map_err(|e| fs_error(&e, "open", &lock))?;
        }
        self.lock = Some(lock);
        Ok(())
    }

    fn release(&self) {
        if let Some(lock) = &self.lock {
            if std::fs::read_to_string(lock).is_ok_and(|t| js::trim(&t) == std::process::id().to_string()) {
                let _ = std::fs::remove_file(lock);
            }
        }
    }

    fn st(&mut self, id: &str) -> &mut Map<String, Value> {
        obj_entry(obj_entry(&mut self.state, "channels"), id)
    }

    fn st_get(&self, id: &str) -> Option<&Map<String, Value>> {
        self.state.get("channels")?.get(id)?.as_object()
    }

    // ── matching ──

    fn name_of(&mut self, id: &str) -> Value {
        if let Some(n) = self.names.get(id) {
            return n.clone();
        }
        let n = self.client.user_name(id);
        self.names.insert(id.to_string(), n.clone());
        n
    }

    fn joined_get(&self, key: &str) -> Option<&Value> {
        self.state.get("joined")?.get(key)
    }

    /// ts/stream.ts consider.
    fn consider(&mut self, ch: &ChannelRef, m: &Value, is_reply: bool, parent: Option<&Value>) -> Result<bool, E> {
        if SKIP_SUBTYPES.contains(&str_of(m, "subtype")) {
            return Ok(false);
        }
        let uid = str_of(m, "user").to_string();
        let bid = str_of(m, "bot_id").to_string();
        let tts = str_of(m, "thread_ts").to_string();
        if let Some(root) = &self.opts.thread_ts {
            if !is_reply || tts != *root {
                return Ok(false);
            }
        }
        if let Some(ids) = &self.opts.replies_to {
            if is_reply && !tts.is_empty() && (ids.contains(&uid) || ids.contains(&bid)) {
                let key = format!("{}:{tts}", ch.id);
                let t = num(str_of(m, "ts"));
                let joined = obj_entry(&mut self.state, "joined");
                let prev = num_v(js::coalesce(joined.get(&key), Some(&json!(0))));
                joined.insert(key, json!(prev.max(t)));
            }
        }
        if (!uid.is_empty() && self.opts.self_users.contains(&uid)) || (!bid.is_empty() && self.opts.self_bots.contains(&bid)) {
            return Ok(false);
        }
        let hit = if self.opts.grep.test(&match_text(m)) {
            Some("grep")
        } else if is_reply && self.opts.replies_to.is_some() && self.in_thread_of(ch, m, parent)? {
            Some("replies-to")
        } else {
            None
        };
        let Some(hit) = hit else { return Ok(false) };
        let ts = str_of(m, "ts").to_string();
        let key = format!("{}:{ts}", ch.id);
        if self.state.get("seen").and_then(|s| s.get(&key)).is_some() {
            return Ok(false);
        }
        let tracked_broadcast = self.opts.threads_file.is_some() && str_of(m, "subtype") == "thread_broadcast";
        if tracked_broadcast || (self.opts.relay.is_some() && !self.opts.once) {
            obj_entry(&mut self.state, "seen").insert(key, json!(num(&ts)));
        }
        let thread_ts = if tts.is_empty() { None } else { Some(tts.clone()) };
        let sender_id = if uid.is_empty() { bid.clone() } else { uid.clone() };
        let sender_name = if !uid.is_empty() {
            self.name_of(&uid)
        } else {
            let un = str_of(m, "username");
            let bp = str_of(js::get(Some(m), "bot_profile").unwrap_or(&Value::Null), "name");
            json!(if !un.is_empty() {
                un
            } else if !bp.is_empty() {
                bp
            } else {
                bid.as_str()
            })
        };
        let ch_name = if ch.is_im {
            match &ch.user {
                Some(u) => format!("@{}", js::to_string(Some(&self.name_of(u)))),
                None => format!("@{}", ch.id),
            }
        } else if ch.is_mpim {
            ch.name.clone()
        } else {
            format!("#{}", ch.name)
        };
        let text = str_of(m, "text").replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&");
        let rec = json!({
            "type": if is_reply { "reply" } else { "message" },
            "channel": { "id": ch.id, "name": ch_name },
            "ts": ts,
            "thread_ts": thread_ts,
            "user": { "id": sender_id, "name": sender_name },
            "text": text,
            "permalink": permalink(&self.opts.team_url, &ch.id, &ts, thread_ts.as_deref()),
            "match": hit,
        });
        out::out(&if self.opts.json { js::stringify(&rec) } else { human_line(&rec)? });
        let files = js::get(Some(m), "files").and_then(Value::as_array).map_or(0, Vec::len);
        self.deliver(&rec, files);
        self.matches += 1;
        Ok(true)
    }

    /// `--inbox`: the match into every subscribing scope's inbox/.
    fn deliver(&self, rec: &Value, files: usize) {
        let Some(known) = &self.opts.inbox else { return };
        let channel_name = Js::from_json(js::get(js::get(Some(rec), "channel"), "name").unwrap_or(&Value::Null));
        let user_name = Js::from_json(js::get(js::get(Some(rec), "user"), "name").unwrap_or(&Value::Null));
        let channel_id = js::to_string(js::get(js::get(Some(rec), "channel"), "id"));
        let user_id = js::to_string(js::get(js::get(Some(rec), "user"), "id"));
        let m = Incoming {
            channel_id: &channel_id,
            channel_name: &channel_name,
            ts: str_of(rec, "ts"),
            thread_ts: js::get(Some(rec), "thread_ts").and_then(Value::as_str),
            user_id: &user_id,
            user_name: &user_name,
            text: str_of(rec, "text"),
            permalink: str_of(rec, "permalink"),
            files,
        };
        let known: Vec<&str> = known.iter().map(String::as_str).collect();
        match inbox::deliver(self.cfg, &m, &crate::scope::now_iso(), &known) {
            Ok(dirs) if dirs.is_empty() => {}
            Ok(dirs) => out::err(&format!("slack stream: delivered {}:{} to {} inbox(es)", m.channel_id, m.ts, dirs.len())),
            // A registry, settings or inbox file the YAML reader cannot
            // vouch for: the TypeScript's yaml words its error, and the
            // stream goes on either way.
            Err(crate::scope::Fail::HandBack) => out::err("slack stream: inbox delivery failed: a .slack-hub/ file could not be read as YAML"),
            Err(crate::scope::Fail::Error(e) | crate::scope::Fail::Restricted(e)) => out::err(&format!("slack stream: inbox delivery failed: {e}")),
        }
    }

    /// ts/stream.ts inThreadOf.
    fn in_thread_of(&mut self, ch: &ChannelRef, m: &Value, parent: Option<&Value>) -> Result<bool, E> {
        let Some(ids) = self.opts.replies_to.clone() else { return Ok(false) };
        if ids.contains(str_of(m, "parent_user_id")) {
            return Ok(true);
        }
        let tts = str_of(m, "thread_ts").to_string();
        if let Some(k) = self.known_member(ch, &ids, &tts, parent) {
            return Ok(k);
        }
        let key = format!("{}:{tts}", ch.id);
        let checked = self.not_joined.as_ref().and_then(|n| n.get(&key)).copied();
        if checked.is_some_and(|c| c >= num(str_of(m, "ts"))) {
            return Ok(false);
        }
        let from = checked.map_or_else(|| "0".to_string(), fmt);
        let read = self.all_replies(&ch.id, &tts, &from)?;
        self.read_membership(ch, &ids, &tts, &read);
        Ok(self.joined_get(&key).is_some())
    }

    /// ts/stream.ts knownMember.
    fn known_member(&self, ch: &ChannelRef, ids: &HashSet<String>, tts: &str, parent: Option<&Value>) -> Option<bool> {
        if self.joined_get(&format!("{}:{tts}", ch.id)).is_some() {
            return Some(true);
        }
        let parent = parent?;
        if ids.contains(str_of(parent, "user")) || ids.contains(str_of(parent, "bot_id")) {
            return Some(true);
        }
        let users: Option<Vec<String>> = js::get(Some(parent), "reply_users").and_then(Value::as_array).map(|a| a.iter().map(|u| u.as_str().unwrap_or("").to_string()).collect());
        if users.as_ref().is_some_and(|u| u.iter().any(|u| ids.contains(u))) {
            return Some(true);
        }
        let count = js::get(Some(parent), "reply_users_count").and_then(Value::as_f64);
        if let Some(u) = &users {
            let complete = match count {
                Some(c) => c <= u.len() as f64,
                None => u.len() < 5,
            };
            if complete {
                return Some(false);
            }
        }
        None
    }

    /// ts/stream.ts readMembership.
    fn read_membership(&mut self, ch: &ChannelRef, ids: &HashSet<String>, tts: &str, read: &[Value]) {
        let key = format!("{}:{tts}", ch.id);
        let posts: Vec<f64> = read.iter().filter(|r| ids.contains(str_of(r, "user")) || ids.contains(str_of(r, "bot_id"))).map(|r| num(str_of(r, "ts"))).collect();
        if !posts.is_empty() {
            let joined = obj_entry(&mut self.state, "joined");
            let prev = num_v(js::coalesce(joined.get(&key), Some(&json!(0))));
            joined.insert(key.clone(), json!(posts.iter().fold(prev, |a, b| a.max(*b))));
            if let Some(n) = &mut self.not_joined {
                n.remove(&key);
            }
            return;
        }
        let prev = self.not_joined.as_ref().and_then(|n| n.get(&key)).copied().unwrap_or(0.0);
        let last = read.iter().map(|r| num(str_of(r, "ts"))).fold(prev, f64::max);
        self.not_joined.get_or_insert_with(HashMap::new).insert(key, last);
    }

    fn all_history(&mut self, channel: &str, oldest: &str) -> Result<Vec<Value>, E> {
        let mut out = Vec::new();
        let mut cursor: Option<String> = None;
        loop {
            let p = self.client.history(channel, oldest, cursor.as_deref())?;
            out.extend(p.messages);
            cursor = p.next;
            if cursor.is_none() {
                return Ok(out);
            }
        }
    }

    fn all_replies(&mut self, channel: &str, ts: &str, oldest: &str) -> Result<Vec<Value>, E> {
        let mut out = Vec::new();
        let mut cursor: Option<String> = None;
        loop {
            let p = self.client.replies(channel, ts, oldest, cursor.as_deref())?;
            out.extend(p.messages);
            cursor = p.next;
            if cursor.is_none() {
                return Ok(out);
            }
        }
    }

    // ── scanning ──

    /// Read a registered thread directly, without looking for its parent in history.
    fn scan_thread(&mut self, ch: &ChannelRef, root: &str, start: f64, horizon: f64, tracked: bool) -> Result<(), E> {
        let saved = self.st(&ch.id).get("threads").and_then(|t| t.get(root)).map(|c| num_v(Some(c)));
        if tracked && saved.is_none() {
            obj_entry(self.st(&ch.id), "threads").insert(root.into(), json!(fmt(start)));
            self.save()?;
        }
        let cursor = saved.unwrap_or(start);
        if tracked && cursor >= horizon {
            return Ok(());
        }
        let ids = self.opts.replies_to.clone();
        let check = ids.as_ref().is_some_and(|ids| self.known_member(ch, ids, root, None).is_none());
        let key = format!("{}:{root}", ch.id);
        let from = if check { cursor.min(self.not_joined.as_ref().and_then(|n| n.get(&key)).copied().unwrap_or(0.0)) } else { cursor };
        let mut replies = self.all_replies(&ch.id, root, &fmt(from))?;
        replies.sort_by(|a, b| num(str_of(a, "ts")).total_cmp(&num(str_of(b, "ts"))));
        let parent = replies.iter().find(|r| str_of(r, "ts") == root);
        if let (true, Some(ids)) = (check, &ids) {
            self.read_membership(ch, ids, root, &replies);
        }
        for reply in &replies {
            let ts = str_of(reply, "ts");
            if ts == root || num(ts) <= cursor || num(ts) > horizon {
                continue;
            }
            let hit = self.consider(ch, reply, true, parent)?;
            obj_entry(self.st(&ch.id), "threads").insert(root.into(), json!(ts));
            if hit {
                self.save()?;
            }
        }
        obj_entry(self.st(&ch.id), "threads").insert(root.into(), json!(fmt(cursor.max(horizon))));
        self.save()
    }

    /// ts/stream.ts scanChannel.
    fn scan_channel(&mut self, ch: &ChannelRef, now_sec: f64, full: bool, tracked: &[String]) -> Result<(), E> {
        let horizon = now_sec - 5.0;
        if let Some(root) = self.opts.thread_ts.clone() {
            let since = num_v(self.st(&ch.id).get("since"));
            return self.scan_thread(ch, &root, since, horizon, false);
        }
        let window_start = now_sec - self.opts.thread_window_sec;
        let cursor = num_v(self.st(&ch.id).get("cursor"));
        let oldest = if full { cursor.min(window_start) } else { cursor };
        let mut msgs = self.all_history(&ch.id, &fmt(oldest))?;
        msgs.sort_by(|a, b| num(str_of(a, "ts")).partial_cmp(&num(str_of(b, "ts"))).unwrap_or(std::cmp::Ordering::Equal));
        let by_ts: Option<HashMap<String, Value>> = self.opts.replies_to.as_ref().map(|_| msgs.iter().map(|x| (str_of(x, "ts").to_string(), x.clone())).collect());
        if let Some(newest) = msgs.last() {
            let t = str_of(newest, "ts").to_string();
            let st = self.st(&ch.id);
            if num(&t) > num_v(js::coalesce(st.get("latest"), Some(&json!("0")))) {
                st.insert("latest".into(), json!(t));
            }
        }
        if full {
            self.st(&ch.id).insert("scanned".into(), json!(fmt(now_sec)));
        }
        for m in &msgs {
            let t = num(str_of(m, "ts"));
            if t <= cursor || t > horizon {
                continue;
            }
            let tts = str_of(m, "thread_ts");
            let parent = if tts.is_empty() { None } else { by_ts.as_ref().and_then(|b| b.get(tts)) };
            let hit = self.consider(ch, m, !tts.is_empty() && tts != str_of(m, "ts"), parent)?;
            self.st(&ch.id).insert("cursor".into(), json!(str_of(m, "ts")));
            if hit {
                self.save()?;
            }
        }
        if num_v(self.st(&ch.id).get("cursor")) < horizon {
            self.st(&ch.id).insert("cursor".into(), json!(fmt(horizon)));
        }
        for p in &msgs {
            let pts = str_of(p, "ts").to_string();
            let latest = num(str_of(p, "latest_reply"));
            if latest == 0.0 || str_of(p, "thread_ts") != pts || tracked.contains(&pts) {
                continue;
            }
            let tc = {
                let st = self.st(&ch.id);
                let since = st.get("since").cloned();
                num_v(js::coalesce(st.get("threads").and_then(|t| t.get(&pts)), since.as_ref()))
            };
            if latest <= tc {
                continue;
            }
            let ids = self.opts.replies_to.clone();
            let check = ids.as_ref().is_some_and(|ids| self.known_member(ch, ids, &pts, Some(p)).is_none());
            let from = if check { tc.min(self.not_joined.as_ref().and_then(|n| n.get(&format!("{}:{pts}", ch.id))).copied().unwrap_or(0.0)) } else { tc };
            let mut reps = self.all_replies(&ch.id, &pts, &fmt(from))?;
            reps.sort_by(|a, b| num(str_of(a, "ts")).partial_cmp(&num(str_of(b, "ts"))).unwrap_or(std::cmp::Ordering::Equal));
            if let (true, Some(ids)) = (check, &ids) {
                self.read_membership(ch, ids, &pts, &reps);
            }
            for r in &reps {
                let t = num(str_of(r, "ts"));
                if str_of(r, "ts") == pts || t <= tc || t > horizon {
                    continue;
                }
                let hit = str_of(r, "subtype") != "thread_broadcast" && self.consider(ch, r, true, Some(p))?;
                obj_entry(self.st(&ch.id), "threads").insert(pts.clone(), json!(str_of(r, "ts")));
                if hit {
                    self.save()?;
                }
            }
            let threads = obj_entry(self.st(&ch.id), "threads");
            let prev = num_v(js::coalesce(threads.get(&pts), Some(&json!("0"))));
            threads.insert(pts, json!(fmt(prev.max(latest.min(horizon)))));
        }
        let threads = obj_entry(self.st(&ch.id), "threads");
        let old: Vec<String> = threads.keys().filter(|k| num(k) < window_start && !tracked.contains(k)).cloned().collect();
        for k in old {
            threads.shift_remove(&k);
        }
        self.save()
    }

    /// ts/stream.ts planCycle: per channel "full", "cursor" or "skip".
    fn plan_cycle(&self, channels: &[ChannelRef], now_sec: f64, period_sec: f64, interval_sec: f64) -> HashMap<String, &'static str> {
        let window_start = now_sec - self.opts.thread_window_sec;
        let once = self.opts.once;
        let st = |c: &ChannelRef| self.st_get(&c.id);
        let scanned = |c: &ChannelRef| st(c).and_then(|s| s.get("scanned"));
        let idle = |c: &ChannelRef| scanned(c).is_some() && num_v(js::coalesce(st(c).and_then(|s| s.get("latest")), Some(&json!("0")))) < window_start;
        let due = |c: &ChannelRef| once || scanned(c).is_none() || now_sec - num_v(scanned(c)) >= period_sec;
        let active: Vec<&ChannelRef> = channels.iter().filter(|c| !idle(c)).collect();
        let cap = if once || period_sec <= interval_sec { usize::MAX } else { (1.0f64).max((active.len() as f64 * interval_sec / period_sec).ceil()) as usize };
        let mut fulls: Vec<&ChannelRef> = active.into_iter().filter(|c| due(c)).collect();
        let key = |c: &ChannelRef| num_v(js::coalesce(scanned(c), Some(&json!("0"))));
        fulls.sort_by(|a, b| key(a).partial_cmp(&key(b)).unwrap_or(std::cmp::Ordering::Equal));
        let mut plan = HashMap::new();
        for c in fulls.into_iter().take(cap) {
            plan.insert(c.id.clone(), "full");
        }
        for c in channels {
            if plan.contains_key(&c.id) {
                continue;
            }
            plan.insert(c.id.clone(), if idle(c) && (c.is_im || c.is_mpim) && !due(c) { "skip" } else { "cursor" });
        }
        plan
    }

    /// The refresh in runStream: list the channels, start new ones.
    fn refresh(&mut self, now_sec: f64) -> Result<(), E> {
        let listed = self.client.list_channels(self.opts.channels.as_deref())?;
        self.channels = listed.into_iter().filter(|c| self.opts.channels.as_ref().is_none_or(|o| o.contains(&c.id))).collect();
        if let Some(only) = &self.opts.channels {
            for id in only {
                if !self.channels.iter().any(|c| &c.id == id) {
                    return Err(E::Fatal(format!("--channel {id}: the identity is not a member of it")));
                }
            }
        }
        let is_first = self.state.get("channels").and_then(Value::as_object).is_none_or(Map::is_empty);
        for c in self.channels.clone() {
            if js::truthy(self.state.get("channels").and_then(|m| m.get(&c.id))) {
                continue;
            }
            let natural = if is_first || self.cycle == 0 { now_sec } else { self.last_refresh_sec };
            let start = natural.min(self.opts.since_sec.map_or(f64::INFINITY, |s| self.run_start_sec - s));
            obj_entry(&mut self.state, "channels").insert(c.id.clone(), json!({ "since": fmt(start), "cursor": fmt(start), "threads": {} }));
        }
        self.last_refresh_sec = now_sec;
        self.save()
    }

    // ── the relay ──

    fn interval(&self) -> f64 {
        match (&self.opts.relay, self.live) {
            (Some(r), Some(true)) => self.opts.interval_ms.max(r.reconcile_ms),
            _ => self.opts.interval_ms,
        }
    }

    fn set_live(&mut self, live: bool, why: &str) {
        if self.live == Some(live) {
            return;
        }
        self.live = Some(live);
        let why = if why.is_empty() { String::new() } else { format!(" ({why})") };
        let reconcile = self.opts.relay.as_ref().map_or(0.0, |r| r.reconcile_ms);
        if live {
            err(&format!("slack stream: relay connected{why} — polling every {}s as a safety net", round_text(self.opts.interval_ms.max(reconcile) / 1000.0)));
        } else {
            err(&format!("slack stream: relay unavailable{why} — polling every {}s", round_text(self.opts.interval_ms / 1000.0)));
        }
        self.rung = true;
    }

    /// What the relay's thread said since the last look.
    fn pump(&mut self) {
        let Some(rx) = self.rx.take() else { return };
        while let Ok(msg) = rx.try_recv() {
            match msg {
                Msg::Hello(h) => self.hello(&h),
                Msg::Bell(seq, bell) => {
                    self.queue.push(Pending { seq, bell, tries: 0.0, due_ms: 0.0, fails: 0.0 });
                    self.rung = true;
                }
                Msg::Live(live, why) => self.set_live(live, &why),
                Msg::Backlog => err(&format!("slack stream: relay backlog over {MAX_QUEUED_BELLS} — pausing the relay until it drains")),
                Msg::Disabled(m) => {
                    if self.live == Some(true) {
                        self.set_live(false, &m);
                    }
                    self.live = Some(false);
                    err(&format!("slack stream: relay disabled for this run: {m} — check SLACK_RELAY_TOKEN"));
                }
            }
        }
        self.rx = Some(rx);
    }

    /// The relay loop's hello handler, on this side.
    fn hello(&mut self, h: &Value) {
        let Some(url) = self.opts.relay.as_ref().map(|r| r.url.clone()) else { return };
        let gap = js::truthy(js::get(Some(h), "gap"));
        if gap {
            self.full = true;
        }
        let relay = self.state.get("relay").filter(|r| r.is_object());
        let same_url = relay.and_then(|r| r.get("url")) == Some(&json!(url));
        let epoch = js::get(Some(h), "epoch");
        let same_epoch = js::strict_eq(relay.and_then(|r| r.get("epoch")), epoch);
        if gap || !same_url || !same_epoch {
            let seq = js::get(Some(h), "seq").cloned().unwrap_or(Value::Null);
            let mut r = Map::new();
            r.insert("url".into(), json!(url));
            r.insert("seq".into(), seq.clone());
            if js::truthy(epoch) {
                r.insert("epoch".into(), epoch.cloned().unwrap_or(Value::Null));
            }
            self.state.insert("relay".into(), Value::Object(r));
            let s = js::to_number(Some(&seq));
            self.handled = self.handled.min(s);
            for p in self.queue.iter_mut().chain(self.retry.iter_mut()) {
                p.seq = p.seq.min(s);
            }
        }
        let via = js::to_string(js::get(Some(h), "via"));
        self.set_live(true, &via);
        // Once per connection: the relay's version against ours.
        if let Some(note) = relay::notice(h, false) {
            err(&format!("slack stream: {note}"));
        }
    }

    /// Start the relay's thread: ts/stream.ts relayLoop.
    fn start_relay(&mut self) {
        let Some(r) = &self.opts.relay else { return };
        let saved = self.state.get("relay").filter(|r| r.is_object());
        let after = if self.opts.since_sec.is_none() && saved.and_then(|s| s.get("url")) == Some(&json!(r.url)) {
            let s = saved.expect("checked");
            Cursor { seq: s.get("seq").cloned().unwrap_or(Value::Null), epoch: s.get("epoch").filter(|e| js::truthy(Some(e))).cloned() }
        } else {
            Cursor { seq: json!(0), epoch: None }
        };
        let Some(subscriber) = self.opts.relay.as_mut().and_then(|r| r.subscriber.take()) else { return };
        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        let pending = self.pending.clone();
        std::thread::spawn(move || relay_loop(subscriber, after, tx, pending));
    }

    /// ts/stream.ts handleBell: true when resolved, false when not visible yet.
    fn handle_bell(&mut self, bell: &Value) -> Result<bool, E> {
        let channel = js::get(Some(bell), "channel");
        if let Some(only) = &self.opts.channels {
            if !only.iter().any(|c| channel == Some(&json!(c))) {
                return Ok(true);
            }
        }
        if let Some(root) = &self.opts.thread_ts {
            if js::get(Some(bell), "thread_ts") != Some(&json!(root)) {
                return Ok(true);
            }
        }
        let self_of = |k: &str| js::get(Some(bell), k).and_then(Value::as_str);
        if js::get(Some(bell), "kind") == Some(&json!("reaction")) {
            if !self.opts.reactions || self_of("self").is_some_and(|s| self.opts.self_users.contains(s)) {
                return Ok(true);
            }
            if self_of("user").is_some_and(|u| self.opts.self_users.contains(u)) {
                return Ok(true);
            }
            if self.opts.json {
                let mut rec = Map::new();
                rec.insert("type".into(), json!("reaction"));
                let mut c = Map::new();
                if let Some(ch) = channel {
                    c.insert("id".into(), ch.clone());
                }
                rec.insert("channel".into(), Value::Object(c));
                if let Some(ts) = js::get(Some(bell), "ts") {
                    rec.insert("ts".into(), ts.clone());
                }
                rec.insert("user".into(), json!({ "id": js::coalesce(js::get(Some(bell), "user"), Some(&json!(""))) }));
                out::out(&js::stringify(&Value::Object(rec)));
            } else {
                let user = match js::coalesce(js::get(Some(bell), "user"), None) {
                    None => "?".to_string(),
                    u => js::to_string(u),
                };
                out::out(&format!("reaction  {}  {}  by {user}", js::to_string(channel), js::to_string(js::get(Some(bell), "ts"))));
            }
            return Ok(true);
        }
        let channel_s = channel.and_then(Value::as_str).unwrap_or("").to_string();
        let mut ch = self.channels.iter().find(|c| Some(&json!(c.id)) == channel).cloned();
        if ch.is_none() {
            // Joined since the last refresh: re-list at most once a minute.
            if now_ms() / 1000.0 - self.last_refresh_sec < 60.0 {
                return Ok(false);
            }
            self.refresh(now_ms() / 1000.0)?;
            ch = self.channels.iter().find(|c| c.id == channel_s).cloned();
        }
        let Some(ch) = ch else { return Ok(true) };
        let Some(since) = self.st_get(&ch.id).map(|s| num_v(s.get("since"))) else { return Ok(true) };
        if self.skipped.contains(&ch.id) {
            return Ok(true);
        }
        let ts = js::get(Some(bell), "ts");
        if num_v(ts) < since {
            return Ok(true);
        }
        if let Some(s) = self_of("self").filter(|s| self.opts.self_users.contains(*s)) {
            let thread = js::get(Some(bell), "thread_ts");
            if self.opts.replies_to.as_ref().is_some_and(|r| r.contains(s)) && js::truthy(thread) {
                let k = format!("{}:{}", ch.id, js::to_string(thread));
                let joined = obj_entry(&mut self.state, "joined");
                let prev = num_v(js::coalesce(joined.get(&k), Some(&json!(0))));
                joined.insert(k.clone(), json!(prev.max(num_v(ts))));
                if let Some(n) = &mut self.not_joined {
                    n.remove(&k);
                }
                self.save()?;
            }
            return Ok(true);
        }
        self.ring_bell(&ch, bell)
    }

    /// ts/stream.ts ringBell.
    fn ring_bell(&mut self, ch: &ChannelRef, bell: &Value) -> Result<bool, E> {
        let bell_ts = js::get(Some(bell), "ts");
        let thread = js::coalesce(js::get(Some(bell), "thread_ts"), None).cloned();
        let is = |x: &Value, v: Option<&Value>| v.is_some_and(|v| js::get(Some(x), "ts") == Some(v) && v.is_string());
        let mut m: Option<Value> = None;
        let mut parent: Option<Value> = None;
        let key = format!("{}:{}", ch.id, thread.as_ref().map_or(String::new(), |t| js::to_string(Some(t))));
        if let (Some(ids), true) = (self.opts.replies_to.clone(), js::truthy(thread.as_ref())) {
            if self.joined_get(&key).is_none() {
                let t = thread.clone().expect("truthy");
                let from = self.not_joined.as_ref().and_then(|n| n.get(&key)).copied().unwrap_or(0.0).min(num_v(bell_ts) - 1.0);
                let ts = js::to_string(Some(&t));
                let read = self.all_replies(&ch.id, &ts, &fmt(from))?;
                m = read.iter().find(|x| is(x, bell_ts)).cloned();
                parent = read.iter().find(|x| is(x, Some(&t))).cloned();
                if m.is_some() {
                    self.read_membership(ch, &ids, &ts, &read);
                }
            }
        }
        let mut cursor: Option<String> = None;
        let mut i = 0;
        while i < 5 && m.is_none() {
            let of = js::to_string(js::coalesce(thread.as_ref(), bell_ts));
            let p = self.client.replies(&ch.id, &of, &fmt(num_v(bell_ts) - 1.0), cursor.as_deref())?;
            m = p.messages.iter().find(|x| is(x, bell_ts)).cloned();
            if parent.is_none() && js::truthy(thread.as_ref()) {
                parent = p.messages.iter().find(|x| is(x, thread.as_ref())).cloned();
            }
            cursor = p.next;
            if cursor.is_none() {
                break;
            }
            i += 1;
        }
        let Some(m) = m else { return Ok(false) };
        let tts = str_of(&m, "thread_ts").to_string();
        let bts = js::to_string(bell_ts);
        let is_reply = !tts.is_empty() && tts != bts && str_of(&m, "subtype") != "thread_broadcast";
        let polled = self.st_get(&ch.id).and_then(|st| {
            if let Some(root) = &self.opts.thread_ts {
                st.get("threads").and_then(|t| t.get(root)).cloned()
            } else if is_reply {
                st.get("threads").and_then(|t| t.get(&tts)).cloned()
            } else {
                st.get("cursor").cloned()
            }
        });
        if let Some(p) = polled {
            if num_v(bell_ts) <= num_v(Some(&p)) {
                return Ok(true);
            }
        }
        let joined = self.state.get("joined").and_then(Value::as_object).map_or(0, Map::len);
        let hit = self.consider(ch, &m, !tts.is_empty() && tts != bts, parent.as_ref())?;
        if hit || self.state.get("joined").and_then(Value::as_object).map_or(0, Map::len) != joined {
            self.save()?;
        }
        Ok(true)
    }

    fn cool_down(&mut self, retry_after: f64) {
        err(&format!("slack stream: rate limited — waiting {}s", js::num_to_string(retry_after)));
        self.cooldown_until = self.cooldown_until.max(now_ms() + retry_after * 1000.0);
    }

    /// ts/stream.ts ack.
    fn ack(&mut self) {
        let url = self.opts.relay.as_ref().map(|r| r.url.clone());
        let Some(Value::Object(r)) = self.state.get_mut("relay") else { return };
        if url.is_none() || r.get("url") != Some(&json!(url)) {
            return;
        }
        let pending: Vec<f64> = self.queue.iter().chain(self.retry.iter()).map(|p| p.seq).collect();
        let seq = if pending.is_empty() {
            js::to_number(r.get("seq")).max(self.handled)
        } else {
            pending.iter().copied().fold(f64::INFINITY, f64::min) - 1.0
        };
        r.insert("seq".into(), json!(0f64.max(seq)));
    }

    fn resolved(&mut self, p: &Pending) {
        self.handled = self.handled.max(p.seq);
        let _ = self.pending.fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| Some(n.saturating_sub(1)));
    }

    /// ts/stream.ts drainBells.
    fn drain_bells(&mut self) -> Result<(), E> {
        let now = now_ms();
        let (due, wait): (Vec<Pending>, Vec<Pending>) = std::mem::take(&mut self.retry).into_iter().partition(|p| p.due_ms <= now);
        self.retry = wait;
        if !due.is_empty() {
            let mut q: Vec<Pending> = due.into_iter().chain(std::mem::take(&mut self.queue)).collect();
            q.sort_by(|a, b| a.seq.partial_cmp(&b.seq).unwrap_or(std::cmp::Ordering::Equal));
            self.queue = q;
        }
        let mut n = 0;
        while !self.queue.is_empty() && n < MAX_DRAIN && !self.aborted() && now_ms() >= self.cooldown_until {
            let mut p = self.queue.remove(0);
            n += 1;
            let bell = p.bell.clone();
            let r = self.handle_bell(&bell);
            let (mut done, mut failed) = match r {
                Ok(d) => (d, None),
                Err(E::RateLimit(after, _)) => {
                    self.cool_down(after);
                    p.due_ms = self.cooldown_until;
                    self.retry.push(p);
                    break;
                }
                Err(E::HandBack) => return Err(E::HandBack),
                Err(e) => (false, Some(e.text())),
            };
            if failed.as_deref().is_some_and(|f| f.contains("thread_not_found") || f.contains("message_not_found")) {
                failed = None;
            }
            let channel = js::to_string(js::get(Some(&p.bell), "channel"));
            if let Some(f) = failed.as_deref().filter(|f| classify(f) == "channel") {
                err(&format!("slack stream: relay bell for {channel} dropped: {f}"));
                done = true;
            }
            if failed.is_none() && self.bells_failing {
                err("slack stream: relay bell reads recovered");
                self.bells_failing = false;
            }
            if done {
                self.resolved(&p);
            } else if let Some(f) = failed {
                p.fails += 1.0;
                if !self.bells_failing {
                    err(&format!("slack stream: relay bell for {channel} failed ({f}) — retrying"));
                }
                self.bells_failing = true;
                p.due_ms = now_ms() + phi_delay(p.fails, 1500.0, 60_000.0);
                self.retry.push(p);
            } else {
                p.tries += 1.0;
                if p.tries >= BELL_TRIES {
                    err(&format!("slack stream: relay bell for {channel} abandoned after {} tries (not visible) — only the poll can find it now", js::num_to_string(p.tries)));
                    self.resolved(&p);
                } else {
                    p.due_ms = now_ms() + phi_delay(p.tries, 1500.0, 60_000.0);
                    self.retry.push(p);
                }
            }
            self.pump();
        }
        // A paused relay waits for room.
        realtime::ring();
        let before = self.state.get("relay").and_then(|r| r.get("seq")).cloned();
        self.ack();
        if n > 0 || !js::strict_eq(self.state.get("relay").and_then(|r| r.get("seq")), before.as_ref()) {
            self.save()?;
        }
        Ok(())
    }

    fn poll_due(&self, last_full_ms: f64) -> bool {
        let t = now_ms();
        (t >= last_full_ms + self.interval() || self.full) && t >= self.cooldown_until
    }

    fn bells_waiting(&self) -> bool {
        let now = now_ms();
        !self.queue.is_empty() || self.retry.iter().any(|p| p.due_ms <= now)
    }

    /// Sleep until `until`, a relay event that rings, or a signal.
    fn sleep_until(&mut self, until: f64) {
        self.rung = false;
        let ms = until - now_ms();
        realtime::warn_timer(ms);
        let deadline = now_ms() + realtime::timer_ms(ms);
        loop {
            let seen = realtime::rings();
            self.pump();
            if self.rung || self.aborted() || now_ms() >= deadline {
                return;
            }
            realtime::wait_until(seen, deadline);
        }
    }

    // ── runStream ──

    fn run(mut self) -> i32 {
        let once = self.opts.once;
        let max_failures = if once { 3.0 } else { 12.0 };
        if self.opts.relay.is_none() && !once {
            let reason = self.opts.poll_reason.clone().unwrap_or_else(|| "no relay configured".into());
            let interval_s = self.opts.interval_ms / 1000.0;
            err(&format!(
                "slack stream: WARNING: polling mode ({reason}) — this is the fallback, not the intended setup: matches arrive up to {}s late (replies under older parents up to {}s) and every cycle spends Slack API calls. For real time, set up the relay (slack relay init) and set SLACK_RELAY_URL + SLACK_RELAY_TOKEN: {RELAY_DOCS}",
                round_text(interval_s),
                round_text(self.opts.thread_scan_sec.max(interval_s)),
            ));
        }
        let code = match self.body(max_failures) {
            Ok(code) => code,
            Err(E::HandBack) => {
                self.release();
                out::hand_back()
            }
            Err(e) => {
                err(&format!("slack stream: fatal: {}", e.text()));
                3
            }
        };
        self.release();
        code
    }

    fn body(&mut self, max_failures: f64) -> Result<i32, E> {
        self.acquire_lock()?;
        self.state = self.load()?;
        // From here on the stream answers: what waited on stderr goes out.
        out::commit();
        // `joined` was recorded for these --replies-to ids, or it goes.
        let joined_by = self.opts.replies_to.as_ref().map(|r| js_sorted(r.iter().cloned().collect()).join(","));
        if self.state.get("joinedBy") != joined_by.as_ref().map(|j| json!(j)).as_ref() {
            self.state.shift_remove("joined");
        }
        match &joined_by {
            Some(j) if !j.is_empty() => {
                self.state.insert("joinedBy".into(), json!(j));
            }
            _ => {
                self.state.shift_remove("joinedBy");
            }
        }
        self.run_start_sec = now_ms() / 1000.0;
        self.last_refresh_sec = self.run_start_sec;
        let mut failures = 0.0;
        let mut last_full_ms = f64::NEG_INFINITY;
        let mut last_skip = String::new();
        if self.opts.since_sec.is_some() {
            self.state.insert("channels".into(), json!({}));
            self.state.shift_remove("seen");
            self.state.shift_remove("relay");
        }
        if !self.opts.once {
            self.start_relay();
        }
        let mut bells_owed = false;
        while !self.aborted() {
            self.pump();
            if self.poll_due(last_full_ms) && !(bells_owed && self.bells_waiting()) {
                self.full = false;
                let now_sec = now_ms() / 1000.0;
                match self.cycle_once(now_sec, &mut last_skip) {
                    Ok(()) => {
                        if failures > 0.0 {
                            err(&format!("slack stream: recovered after {} failed attempt(s)", js::num_to_string(failures)));
                        }
                        failures = 0.0;
                    }
                    Err(E::HandBack) => return Err(E::HandBack),
                    Err(e) => {
                        let text = e.text();
                        if matches!(e, E::Fatal(_)) || classify(&text) == "fatal" {
                            err(&format!("slack stream: fatal: {text}"));
                            return Ok(3);
                        }
                        failures += 1.0;
                        if failures >= max_failures {
                            err(&format!("slack stream: giving up after {} consecutive failures: {text}", js::num_to_string(failures)));
                            return Ok(3);
                        }
                        let delay = phi_delay(failures, 2000.0, 300_000.0);
                        err(&format!(
                            "slack stream: {text} — reconnecting in {}s (attempt {}/{})",
                            js::to_fixed(delay / 1000.0, 1),
                            js::num_to_string(failures),
                            js::num_to_string(max_failures)
                        ));
                        realtime::sleep(delay);
                        self.full = true;
                        continue;
                    }
                }
                self.cycle += 1;
                let window = self.opts.thread_window_sec;
                prune(&mut self.state, "seen", now_sec - window - 86400.0);
                prune(&mut self.state, "joined", now_sec - JOINED_TTL_SEC);
                if self.opts.once {
                    self.save()?;
                    if self.matches == 0 {
                        err(&format!("slack stream: no matches in {} channel(s)", self.channels.len() - self.skipped.len()));
                    }
                    return Ok(if self.matches > 0 { 0 } else { 2 });
                }
                last_full_ms = now_sec * 1000.0;
                bells_owed = true;
            }
            if self.aborted() {
                break;
            }
            let now = now_ms();
            let next = if !self.queue.is_empty() || self.full { now } else { self.retry.iter().map(|p| p.due_ms).fold(last_full_ms + self.interval(), f64::min) };
            let until = self.cooldown_until.max(next);
            if until > now {
                self.sleep_until(until);
            }
            self.pump();
            if self.poll_due(last_full_ms) && !(bells_owed && self.bells_waiting()) {
                continue;
            }
            self.drain_bells()?;
            bells_owed = false;
        }
        Ok(0)
    }

    /// One poll cycle: refresh every tenth, then each channel as planned.
    fn cycle_once(&mut self, now_sec: f64, last_skip: &mut String) -> Result<(), E> {
        let tracked = self.opts.threads_file.as_deref().map(read_tracked_threads).transpose()?.unwrap_or_default();
        let start = self.run_start_sec - self.opts.since_sec.unwrap_or(0.0);
        if self.cycle.is_multiple_of(10) {
            self.refresh(now_sec)?;
        }
        let period_sec = self.opts.thread_scan_sec.max(0.0);
        let live: Vec<ChannelRef> = self.channels.iter().filter(|c| !self.skipped.contains(&c.id)).cloned().collect();
        let plan = self.plan_cycle(&live, now_sec, period_sec, self.interval() / 1000.0);
        for ch in self.channels.clone() {
            if self.aborted() {
                break;
            }
            if self.skipped.contains(&ch.id) {
                continue;
            }
            let mode = if self.opts.thread_ts.is_some() { "full" } else { plan.get(&ch.id).copied().unwrap_or("full") };
            let tracked_roots = tracked.get(&ch.id).map_or(&[][..], Vec::as_slice);
            let mut history_pending = mode != "skip";
            let mut roots = tracked_roots.iter();
            let mut root = roots.next();
            let window_start = now_sec - self.opts.thread_window_sec;
            while !self.aborted() && (history_pending || root.is_some()) {
                let idle_due = history_pending && {
                    let st = self.st(&ch.id);
                    mode == "cursor"
                        && st.get("scanned").is_some()
                        && num_v(js::coalesce(st.get("latest"), Some(&json!("0")))) < window_start
                        && now_sec - num_v(st.get("scanned")) >= period_sec
                };
                let result = if history_pending {
                    self.scan_channel(&ch, now_sec, mode == "full", tracked_roots)
                } else if let Some(root) = root {
                    self.scan_thread(&ch, root, start.max(num(root)), now_sec - 5.0, true)
                } else {
                    break;
                };
                match result {
                    Ok(()) => {
                        if idle_due {
                            self.st(&ch.id).insert("scanned".into(), json!(fmt(now_sec)));
                            self.save()?;
                        }
                        if history_pending {
                            history_pending = false;
                        } else {
                            root = roots.next();
                        }
                    }
                    Err(E::Other(m)) if !history_pending && (m.contains("thread_not_found") || m.contains("message_not_found") || classify(&m) == "channel") => {
                        if let Some(ts) = root {
                            err(&format!("slack stream: cannot read tracked thread {}:{ts}: {m}", ch.id));
                        }
                        root = roots.next();
                    }
                    Err(E::RateLimit(after, _)) => {
                        self.cool_down(after);
                        realtime::sleep(self.cooldown_until - now_ms());
                        if self.aborted() {
                            break;
                        }
                    }
                    Err(e @ (E::Other(_) | E::Fatal(_))) if classify(&e.text()) == "channel" => {
                        self.skipped.insert(ch.id.clone());
                        *last_skip = e.text();
                        let label = if ch.is_im { ch.id.clone() } else { format!("#{}", ch.name) };
                        err(&format!("slack stream: skipping {label} ({}): {}", ch.id, e.text()));
                        break;
                    }
                    Err(e) => return Err(e),
                }
            }
        }
        if !self.channels.is_empty() && self.channels.iter().all(|c| self.skipped.contains(&c.id)) {
            return Err(E::Fatal(format!("every channel failed — nothing left to watch (last: {last_skip})")));
        }
        Ok(())
    }
}

fn read_tracked_threads(path: &str) -> Result<HashMap<String, Vec<String>>, E> {
    let text = std::fs::read_to_string(path)
        .map_err(|_| E::Fatal(format!("--threads-file: cannot read {path}")))?;
    let mut tracked: HashMap<String, Vec<String>> = HashMap::new();
    for (i, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((channel, root)) = line.split_once(':').filter(|(c, t)| resolve::is_channel_id(c) && settings::is_ts(t)) else {
            return Err(E::Fatal(format!("--threads-file: {path}:{}: expected CHANNEL_ID:THREAD_TS", i + 1)));
        };
        let roots = tracked.entry(channel.into()).or_default();
        if !roots.iter().any(|ts| ts == root) {
            roots.push(root.into());
        }
    }
    Ok(tracked)
}

/// pruneSeen / pruneJoined: entries older than `oldest` go, and the map
/// with them when it is empty.
fn prune(state: &mut Map<String, Value>, key: &str, oldest: f64) {
    let Some(Value::Object(m)) = state.get_mut(key) else { return };
    let old: Vec<String> = m.iter().filter(|(_, t)| js::to_number(Some(t)) < oldest).map(|(k, _)| k.clone()).collect();
    for k in old {
        m.shift_remove(&k);
    }
    if m.is_empty() {
        state.shift_remove(key);
    }
}

/// `mkdirSync(dir, { recursive: true })`, as bun 1.4 does it on Windows too
/// (profiles_write::bun_mkdir_on_windows): there the folder of a `--state`
/// given by its bare name, `.`, is EEXIST.
fn mkdir_p(dir: &str) -> Result<(), E> {
    match crate::profiles_write::bun_mkdir_on_windows(dir) {
        Ok(()) => {}
        Err(Some(message)) => return Err(E::Other(message)),
        // Where bun's answer was not measured: as elsewhere.
        Err(None) => {}
    }
    if !std::path::Path::new(dir).is_dir() {
        std::fs::create_dir_all(dir).map_err(|e| fs_error(&e, "mkdir", dir))?;
    }
    Ok(())
}

fn fs_error(e: &std::io::Error, syscall: &str, path: &str) -> E {
    E::Other(crate::profiles_write::fs_message(e, syscall, Some(std::path::Path::new(path))))
}

/// node:path's `dirname`, for the directory to create.
#[cfg(not(windows))]
fn dirname(path: &str) -> String {
    crate::scope::dirname(path)
}

/// node:path's `dirname` on Windows, which also splits at `\` and keeps a
/// drive's root (`C:\`).
#[cfg(windows)]
fn dirname(path: &str) -> String {
    match std::path::Path::new(path).parent() {
        Some(p) if p.as_os_str().is_empty() => ".".into(),
        Some(p) => p.to_string_lossy().into_owned(),
        None => path.into(),
    }
}

/// `_internals.pidAlive`: `process.kill(pid, 0)` succeeds, or fails with EPERM.
#[cfg(unix)]
fn pid_alive(pid: f64) -> bool {
    if !(1.0..=i32::MAX as f64).contains(&pid) || pid.fract() != 0.0 {
        return false;
    }
    // SAFETY: kill(2) with signal 0 only checks.
    let r = unsafe { libc::kill(pid as i32, 0) };
    r == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

/// `_internals.pidAlive` on Windows: bun's process.kill(pid, 0) there is
/// libuv's uv_kill. It opens the process (terminate, query, synchronize) and
/// asks its exit code: STILL_ACTIVE is alive, and so is an error libuv calls
/// EPERM (access denied, a privilege not held: the System process, another
/// user's); any other answer is ESRCH or another error, not alive. Measured
/// with bun 1.4.0 on windows-latest: pids 1, 2, 3, 8 and 999999999 throw
/// ESRCH, 4 and 5 (the System process) EPERM.
#[cfg(windows)]
pub(crate) fn pid_alive(pid: f64) -> bool {
    use crate::realtime::win32;
    if !(1.0..=i32::MAX as f64).contains(&pid) || pid.fract() != 0.0 {
        return false;
    }
    let eperm = || matches!(std::io::Error::last_os_error().raw_os_error(), Some(win32::ERROR_ACCESS_DENIED | win32::ERROR_PRIVILEGE_NOT_HELD));
    // SAFETY: OpenProcess only opens a handle, which is closed below.
    let h = unsafe { win32::OpenProcess(win32::PROCESS_TERMINATE | win32::PROCESS_QUERY_INFORMATION | win32::SYNCHRONIZE, 0, pid as u32) };
    if h.is_null() {
        return eperm();
    }
    let mut code = 0u32;
    // SAFETY: `h` is an open process handle; `code` is a valid out-pointer.
    let alive = if unsafe { win32::GetExitCodeProcess(h, &mut code) } == 0 { eperm() } else { code == win32::STILL_ACTIVE };
    // SAFETY: closing the handle opened above, once.
    unsafe { win32::CloseHandle(h) };
    alive
}

/// ts/stream.ts relayLoop, on its own thread: subscribe, resume where the
/// last connection stopped, back off (φ, 2 s to 60 s) between tries.
fn relay_loop(sub: Subscriber, mut after: Cursor, tx: mpsc::Sender<Msg>, pending: Arc<AtomicUsize>) {
    let mut attempt = 0.0;
    loop {
        // Flow control: after an overflow, let the backlog drain first.
        while pending.load(Ordering::SeqCst) >= MAX_QUEUED_BELLS / 2 && realtime::stopped().is_none() {
            let seen = realtime::rings();
            realtime::wait_until(seen, now_ms() + 1000.0);
        }
        if realtime::stopped().is_some() {
            return;
        }
        let mut paused = false;
        let mut why = "stream closed".to_string();
        let from = after.clone();
        let r = sub.subscribe(&from, &mut |ev| match ev {
            Event::Hello(h) => {
                attempt = 0.0;
                after = Cursor { seq: js::get(Some(&h), "seq").cloned().unwrap_or(Value::Null), epoch: js::get(Some(&h), "epoch").filter(|e| js::truthy(Some(e))).cloned() };
                let _ = tx.send(Msg::Hello(h));
                realtime::ring();
                true
            }
            Event::Bell(seq, bell) => {
                if paused {
                    return false;
                }
                if pending.load(Ordering::SeqCst) >= MAX_QUEUED_BELLS {
                    let _ = tx.send(Msg::Backlog);
                    paused = true;
                    let _ = tx.send(Msg::Live(false, "paused while its backlog drains".into()));
                    realtime::ring();
                    return false;
                }
                after = Cursor { seq: json!(seq), epoch: after.epoch.clone() };
                pending.fetch_add(1, Ordering::SeqCst);
                let _ = tx.send(Msg::Bell(seq, bell));
                realtime::ring();
                true
            }
        });
        match r {
            Err(Failed::Auth(m)) => {
                let _ = tx.send(Msg::Disabled(m));
                realtime::ring();
                return;
            }
            Err(Failed::Other(m)) => why = m,
            Ok(()) => {}
        }
        if realtime::stopped().is_some() {
            return;
        }
        if paused {
            continue;
        }
        let _ = tx.send(Msg::Live(false, why));
        realtime::ring();
        attempt += 1.0;
        realtime::sleep(phi_delay(attempt, 2000.0, 60_000.0));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sources_as_javascriptcore_writes_them() {
        for (p, s) in [
            ("", "(?:)"),
            ("a/b", "a\\/b"),
            ("[/]", "[/]"),
            ("a\\/b", "a\\/b"),
            ("\n", "\\n"),
            ("a\r\u{2028}\u{2029}b", "a\\r\\u2028\\u2029b"),
            ("/", "\\/"),
            ("\\\\/", "\\\\\\/"),
            ("[/]/[\\]/]", "[/]\\/[\\]/]"),
            ("\\\n", "\\n"),
        ] {
            assert_eq!(regexp_source(p), s, "{p:?}");
        }
    }

    /// What bun 1.4 gives for `new RegExp(p).test(t)` over these texts (one
    /// digit each; "ERR": it throws). A pattern regress refuses is handed back,
    /// whatever bun does with it; one it takes must match bun exactly, and
    /// one bun refuses must be refused.
    #[test]
    fn grep_patterns_as_javascriptcore_runs_them() {
        let texts = ["pL", "p{L}", "L", "k<x>", "\\c", "a{", "]", "ab", "deploy 12", "a-b_c", "A", "", "aa", "8", "\u{8}", "\u{1}", "x", "/", "\n", "\u{0}", "a", "-", "_"];
        let bun = [
            ("\\p{L}", "01000000000000000000000"),
            ("\\k<x>", "00010000000000000000000"),
            ("\\c", "00001000000000000000000"),
            ("a{", "00000100000000000000000"),
            ("]", "00000010000000000000000"),
            ("(?<=a)b", "00000001000000000000000"),
            ("\\d+", "00000000100001000000000"),
            ("[\\w-]+", "11111101111011001000111"),
            ("\\bdeploy\\b", "00000000100000000000000"),
            ("x{2,1}", "ERR"),
            ("\\u{41}", "00000000000000000000000"),
            ("^$", "00000000000100000000000"),
            ("(?<n>a)\\k<n>", "00000000000010000000000"),
            ("\\8", "00000000000001000000000"),
            ("[\\b]", "00000000000000100000000"),
            ("\\cA", "00000000000000010000000"),
            ("a|", "11111111111111111111111"),
            ("(?:)", "11111111111111111111111"),
            ("\\/", "00000000000000000100000"),
            ("[^]", "11111111111011111111111"),
            ("\\1(a)", "00000101010010000000100"),
            ("\\0", "00000000000000000001000"),
            ("\\00", "00000000000000000001000"),
            ("(?=a)*", "11111111111111111111111"),
            ("a{1}?", "00000101010010000000100"),
            ("\\p", "11000000100000000000000"),
            ("\\-", "00000000010000000000010"),
            ("\\_", "00000000010000000000001"),
            ("(", "ERR"),
            ("[", "ERR"),
            ("a**", "ERR"),
        ];
        let mut wrong = Vec::new();
        for (p, want) in bun {
            if let Ok(re) = grep_regex(p, "") {
                let got: String = texts.iter().map(|t| if re.test(t) { '1' } else { '0' }).collect();
                if got != want {
                    wrong.push(format!("{p:?}: bun {want}, here {got}"));
                }
            }
        }
        // -i, over Unicode text (UTF-16 code units, as JavaScript holds it).
        let texts = ["a\nb", "a\u{2028}b", "\u{feff}", "ÄRGER", "Σ", "ς", "s", "K", "\u{212a}", "ÿ", "Deploy now", "x rollback", "deploy\nnext", "xy zy", "é", "🎉", "a🎉"];
        let bun = [
            (".", "11111111111111111"),
            ("a.b", "00000000000000000"),
            ("\\s", "11100000001111000"),
            ("ärger", "00010000000000000"),
            ("σ", "00001100000000000"),
            ("ſ", "00000000000000000"),
            ("k", "00000001000100000"),
            ("\\w+", "11010011001111001"),
            ("[a-z]+", "11010011001111001"),
            ("deploy|rollback", "00000000001110000"),
            ("^deploy", "00000000001010000"),
            ("deploy$", "00000000000000000"),
            ("(?<!x)y", "00000000001011000"),
            ("\\bé", "00000000000000000"),
            ("🎉", "00000000000000011"),
            ("[🎉]", "00000000000000011"),
            (".🎉", "00000000000000001"),
            ("\\uD83C", "00000000000000011"),
        ];
        for (p, want) in bun {
            if let Ok(re) = grep_regex(p, "i") {
                let got: String = texts.iter().map(|t| if re.test(t) { '1' } else { '0' }).collect();
                if got != want {
                    wrong.push(format!("{p:?} -i: bun {want}, here {got}"));
                }
            }
        }
        let texts = ["🎉 Deploy", "a🎉b", "ı", "İ", "ſ", "\u{212a}", "x🎉", "🎉", "ÿ", "Ÿ"];
        let bun = [
            ("deploy", "1000000000"),
            ("i", "0000000000"),
            ("I", "0000000000"),
            ("s", "0000000000"),
            ("k", "0000000000"),
            (".", "1111111111"),
            ("\\W", "1111111111"),
            ("[^a-z]", "1111111111"),
            ("a.b", "0000000000"),
            ("\\S\\S", "1100001100"),
            ("x\\b", "0000001000"),
            ("^.$", "0011110011"),
            ("^..$", "0000000100"),
        ];
        for (p, want) in bun {
            if let Ok(re) = grep_regex(p, "i") {
                let got: String = texts.iter().map(|t| if re.test(t) { '1' } else { '0' }).collect();
                if got != want {
                    wrong.push(format!("{p:?} -i: bun {want}, here {got}"));
                }
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    #[test]
    fn permalinks() {
        assert_eq!(permalink("https://acme.slack.com", "C1", "1700000000.000100", None), "https://acme.slack.com/archives/C1/p1700000000000100");
        assert_eq!(permalink("https://acme.slack.com/", "C1", "1700000000.000200", Some("1700000000.000100")), "https://acme.slack.com/archives/C1/p1700000000000200?thread_ts=1700000000.000100&cid=C1");
        assert_eq!(permalink("u/", "C1", "1.2", Some("1.2")), "u/archives/C1/p12");
    }

    #[test]
    fn match_text_joins_attachments() {
        let m = json!({ "text": "a", "attachments": [{ "pretext": "p", "text": "", "fallback": "f" }, "x", null] });
        assert_eq!(match_text(&m), "a\np\nf");
    }
}
