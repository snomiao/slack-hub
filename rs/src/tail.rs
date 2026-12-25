//! `slack tail [target]` (ts/tail.ts cmdTail, ts/rtm.ts): new messages in a
//! channel as they come, one line each, until SIGINT (exit 0), `--timeout`,
//! or the first message from someone else with `--exit-on-message`.
//!
//! It polls conversations.history (plus the watched thread's replies) every
//! `--interval` ms. With a desktop token and its cookie (and none of
//! `--since`, `--timeout`, `--exit-on-message`, `--no-rtm`) it first tries
//! RTM: client.boot's WebSocket, three times 2 s apart, then polls. Lines are
//! written as `process.stdout.write` writes them; RTM's notes go to stderr
//! as `process.stderr.write` does. On Windows, Ctrl+C (or Ctrl+Break) is the
//! SIGINT (rs/src/realtime.rs).

use crate::api::{Api, Fail};
use crate::cache::Cache;
use crate::middleware::Ready;
use crate::msgfmt::{self, Fmt};
use crate::yargs::Argv;
use crate::{cli, conversations, js, out, realtime, target};
use serde_json::{json, Value};
use std::collections::{HashSet, VecDeque};

/// ts/tail.ts parseSince (and stream's parseDuration): `<n>s|m|h|d` in
/// seconds.
pub fn parse_since(s: &str) -> Result<f64, String> {
    let bad = || format!("Invalid --since format: \"{s}\" (expected e.g. 10m, 2h, 1d)");
    let unit = s.chars().last().ok_or_else(bad)?;
    let num = &s[..s.len() - unit.len_utf8()];
    let (int, frac) = match num.split_once('.') {
        Some((i, f)) => (i, Some(f)),
        None => (num, None),
    };
    let digits = |d: &str| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit());
    if !digits(int) || frac.is_some_and(|f| !digits(f)) {
        return Err(bad());
    }
    let n: f64 = num.parse().map_err(|_| bad())?;
    match unit {
        's' => Ok(n),
        'm' => Ok(n * 60.0),
        'h' => Ok(n * 3600.0),
        'd' => Ok(n * 86400.0),
        _ => Err(bad()),
    }
}

/// ts/tail.ts resolveThreadTs: a dotted ts, 16 digits, or a permalink.
fn resolve_thread_ts(r: &str) -> Result<String, String> {
    if r.contains("slack.com") {
        let p = target::parse_slack_permalink(r);
        let ts = p.as_ref().and_then(|p| p.thread_ts.clone().or_else(|| p.ts.clone()));
        return match ts {
            Some(t) if !t.is_empty() => Ok(t),
            _ => Err(format!("--watch-thread: could not extract a timestamp from \"{r}\"")),
        };
    }
    let b = r.as_bytes();
    if target::is_slack_ts(r) {
        return Ok(r.to_string());
    }
    if b.len() == 16 && b.iter().all(u8::is_ascii_digit) {
        return Ok(format!("{}.{}", &r[..10], &r[10..]));
    }
    Err(format!("--watch-thread: \"{r}\" is not a valid ts or permalink"))
}

/// `typeof v === "string" ? v : ""`.
fn str_of<'a>(m: &'a Value, k: &str) -> &'a str {
    js::get(Some(m), k).and_then(Value::as_str).unwrap_or("")
}

/// `Number(ts) || 0`.
fn ts_num(ts: &str) -> f64 {
    let n = js::string_to_number(ts);
    if n.is_nan() {
        0.0
    } else {
        n
    }
}

/// A thread reply (not a root or a broadcast).
fn is_thread_reply(m: &Value) -> bool {
    let tts = str_of(m, "thread_ts");
    !tts.is_empty() && tts != str_of(m, "ts")
}

/// The `seen` Set: insertion order, the oldest dropped past 1000.
#[derive(Default)]
pub struct Seen {
    order: VecDeque<String>,
    set: HashSet<String>,
}

impl Seen {
    pub fn has(&self, ts: &str) -> bool {
        self.set.contains(ts)
    }

    pub fn add(&mut self, ts: &str) {
        if self.set.insert(ts.to_string()) {
            self.order.push_back(ts.to_string());
        }
        if self.set.len() > 1000 {
            if let Some(o) = self.order.pop_front() {
                self.set.remove(&o);
            }
        }
    }
}

/// What a line is filtered by (ts/tail.ts PollOpts).
struct Filter {
    thread: Option<String>,
    watch_thread: Option<String>,
    me: bool,
    my_user_id: Option<String>,
}

impl Filter {
    /// Whether `m` (with its `ts`) is shown, as pollCycle and the RTM handler
    /// decide after the seen check.
    fn shows(&self, m: &Value, ts: &str) -> bool {
        let subtype = str_of(m, "subtype");
        if subtype == "message_changed" || subtype == "message_deleted" {
            return false;
        }
        if let Some(t) = &self.thread {
            let parent = match js::get(Some(m), "thread_ts") {
                Some(Value::String(p)) => p.as_str(),
                _ => ts,
            };
            if parent != t && ts != t {
                return false;
            }
        }
        if let Some(w) = &self.watch_thread {
            if is_thread_reply(m) && str_of(m, "thread_ts") != w {
                return false;
            }
        }
        if let (true, Some(me)) = (self.me, &self.my_user_id) {
            if !str_of(m, "text").contains(&format!("<@{me}>")) {
                return false;
            }
        }
        true
    }
}

/// ts/tail.ts formatTailLine (and rtm.ts formatRtmLine, which looks up
/// without a cookie).
fn line(fmt: &mut Fmt, token: &str, m: &Value, cookie: Option<&str>) -> String {
    let raw_ts = match js::get(Some(m), "ts") {
        Some(Value::String(t)) => t.as_str(),
        _ => "0.000000",
    };
    let stamp = msgfmt::slack_ts_to_iso(raw_ts);
    let handle = match (js::get(Some(m), "user"), js::get(Some(m), "username")) {
        (Some(Value::String(uid)), _) => {
            let key = format!("@{uid}");
            if !fmt.mem.contains_key(&key) {
                let h = fmt.user_handle(token, uid, cookie);
                fmt.mem.insert(key.clone(), h);
            }
            js::to_string(js::coalesce(fmt.mem.get(&key), Some(&Value::String(uid.clone()))))
        }
        (_, Some(Value::String(u))) => u.clone(),
        _ => "?".to_string(),
    };
    let raw = str_of(m, "text");
    if !msgfmt::mentions_safe(raw) {
        // A RegExp the TypeScript cannot build, or one that matches otherwise.
        out::hand_back()
    }
    let resolved = msgfmt::resolve_date_markup(&fmt.resolve_mentions(token, raw, cookie));
    let mut lines = resolved.split('\n');
    let mut body = lines.next().unwrap_or("").to_string();
    for l in lines {
        body.push_str("\n  ");
        body.push_str(l);
    }
    let mark = if is_thread_reply(m) { "↳ " } else { "" };
    format!("{stamp}  {mark}@{handle}:  {body}")
}

/// What one poll found (ts/tail.ts pollCycle's result).
struct Cycle {
    new_cursor: String,
    lines: Vec<String>,
    next_page: Option<String>,
    emitted_other: bool,
}

/// `asArray(v).map(asRecord)`.
fn records(v: Option<&Value>) -> Vec<Value> {
    js::array(v).iter().map(|m| if m.is_object() { m.clone() } else { json!({}) }).collect()
}

/// ts/tail.ts pollCycle.
#[allow(clippy::too_many_arguments)]
fn poll_cycle(api: &Api, fmt: &mut Fmt, token: &str, channel: &str, cursor: &str, f: &Filter, seen: &mut Seen, page: Option<&str>, cookie: Option<&str>) -> Result<Cycle, Fail> {
    let oldest = if page.is_some() || cursor.is_empty() { None } else { Some(cursor) };
    let hist = conversations::history_page(api, token, channel, "20", oldest, page, cookie)?;
    let hist = if hist.is_object() { hist } else { json!({}) };
    let mut hist_msgs = records(js::get(Some(&hist), "messages"));
    hist_msgs.reverse();
    let meta = js::get(Some(&hist), "response_metadata").filter(|m| m.is_object());
    let next_page = match (js::get(Some(&hist), "has_more"), js::get(meta, "next_cursor")) {
        (Some(Value::Bool(true)), Some(Value::String(c))) => Some(c.clone()),
        _ => None,
    };
    let mut reply_msgs = Vec::new();
    if let (Some(w), None) = (&f.watch_thread, page) {
        let rep = conversations::replies(api, token, channel, w, "50", cookie)?;
        reply_msgs = records(js::get(Some(&rep), "messages")).into_iter().filter(|m| str_of(m, "ts") != w).collect();
    }
    let mut entries: Vec<(Value, bool)> = hist_msgs.into_iter().map(|m| (m, true)).chain(reply_msgs.into_iter().map(|m| (m, false))).collect();
    entries.sort_by(|a, b| ts_num(str_of(&a.0, "ts")).partial_cmp(&ts_num(str_of(&b.0, "ts"))).unwrap_or(std::cmp::Ordering::Equal));
    let mut lines = Vec::new();
    let mut new_cursor = cursor.to_string();
    let mut emitted_other = false;
    for (m, from_history) in entries {
        let ts = str_of(&m, "ts").to_string();
        if ts.is_empty() || seen.has(&ts) || !f.shows(&m, &ts) {
            continue;
        }
        seen.add(&ts);
        lines.push(line(fmt, token, &m, cookie));
        if from_history {
            new_cursor = ts;
        }
        let u = str_of(&m, "user");
        if f.my_user_id.as_deref().is_none_or(|me| u != me) {
            emitted_other = true;
        }
    }
    Ok(Cycle { new_cursor, lines, next_page, emitted_other })
}

/// `process.on("SIGINT", () => { signal.abort(); process.exit(0); })`.
fn exit_now(_: i32) {
    // `process.exit(0)`: main()'s exit hook (SLACK_HUB_TIMING) too.
    out::timing_exit();
    std::process::exit(0)
}

pub fn run(ready: &Ready, argv: &Argv) -> ! {
    let opts = (|| {
        Some((
            cli::opt_str(argv, "target")?,
            cli::opt_str(argv, "since")?,
            cli::opt_str(argv, "thread")?,
            cli::opt_str(argv, "watch-thread")?,
            cli::opt_str(argv, "timeout")?,
            argv.get("interval")?.as_f64()?,
        ))
    })();
    let Some((t, since, thread, watch, timeout, interval)) = opts else { out::hand_back() };
    // A delay setTimeout warns about (negative, past 2^31-1 ms) is printed
    // in bun's words, with its pid.
    if !(0.0..=2_147_483_647.0).contains(&interval) {
        out::hand_back()
    }
    let (Some(token), Ok(api)) = (ready.token.as_deref(), Api::new(&ready.cfg)) else { out::hand_back() };
    ready.tok();
    realtime::catch(&[realtime::SIGINT], Some(exit_now));
    out::commit();
    let o = Opts { since, thread, watch, timeout, interval, me: cli::flag(argv, "me"), exit_on_message: cli::flag(argv, "exit-on-message"), rtm: cli::flag(argv, "rtm"), health_line: cli::flag(argv, "health-line") };
    match cmd_tail(&api, token, ready.cookie.as_deref(), t.as_deref(), &o) {
        Ok(()) => out::exit(0),
        Err(Fail::HandBack) => out::hand_back(),
        Err(e) => cli::fail(&e.message()),
    }
}

struct Opts {
    since: Option<String>,
    thread: Option<String>,
    watch: Option<String>,
    timeout: Option<String>,
    interval: f64,
    me: bool,
    exit_on_message: bool,
    rtm: bool,
    health_line: bool,
}

/// How often the health line repeats while the tail is up (ts/tail.ts).
const HEALTH_INTERVAL_MS: f64 = 60_000.0;

/// ts/tail.ts cmdTail.
fn cmd_tail(api: &Api, token: &str, cookie: Option<&str>, t: Option<&str>, o: &Opts) -> Result<(), Fail> {
    use realtime::now_ms;
    let Some(t) = t.filter(|t| !t.is_empty()) else {
        if o.me {
            out::err("slack tail --me requires a <target> channel.\nCross-channel mention streaming is not yet supported.\nUse: slack tail \"#channel\" --me");
        } else {
            out::err("Usage: slack tail <#channel|@user>\n  Run `slack tail --help` for details.");
        }
        out::exit(1)
    };
    let channel = crate::resolve::resolve_channel(api, token, t, cookie)?;
    let interval = o.interval;
    let deadline = match o.timeout.as_deref().filter(|t| !t.is_empty()) {
        Some(t) => now_ms() + parse_since(t).map_err(Fail::Error)? * 1000.0,
        None => f64::INFINITY,
    };
    let mut fmt = Fmt::new(api, Cache::new(api.cfg().home().join(".config/slack-cli/cache.json")));
    let mut seen = Seen::default();

    // Preflight: can the channel be read at all?
    match api.get(token, "conversations.info", &[("channel", &channel)], cookie) {
        Ok(info) => {
            if js::get(js::get(Some(&info), "channel"), "is_archived") == Some(&Value::Bool(true)) {
                out::err("Warning: this channel is archived — no new messages will arrive.");
            }
        }
        Err(Fail::HandBack) => return Err(Fail::HandBack),
        Err(e) => {
            let msg = e.message();
            if msg.contains("not_in_channel") {
                out::err("Error: you are not a member of that channel. Join it in Slack first, then retry.");
                out::exit(1)
            }
            if msg.contains("missing_scope") {
                out::err("Error: token lacks the required history scope. Check your token's channels:history (or groups:history) permission.");
                out::exit(1)
            }
            if msg.contains("channel_not_found") {
                out::err("Error: channel not found — it may be a private channel inaccessible with your token.");
                out::exit(1)
            }
            out::err(&format!("Warning: preflight check failed: {msg}"));
        }
    }

    let since = o.since.as_deref().filter(|s| !s.is_empty());
    let mut cursor = match since {
        Some(s) => js::to_fixed(now_ms() / 1000.0 - parse_since(s).map_err(Fail::Error)?, 6),
        None => {
            let h = conversations::history_page(api, token, &channel, "1", None, None, cookie)?;
            match records(js::get(Some(&h), "messages")).first().and_then(|m| js::get(Some(m), "ts")) {
                Some(Value::String(ts)) => {
                    seen.add(ts);
                    ts.clone()
                }
                _ => js::to_fixed(now_ms() / 1000.0, 6),
            }
        }
    };

    let mut my_user_id = None;
    if o.me || o.exit_on_message {
        let info = api.get(token, "auth.test", &[], cookie)?;
        match js::coalesce(js::get(Some(&info), "user_id"), None) {
            None => {}
            Some(Value::String(u)) => my_user_id = Some(u.clone()).filter(|u| !u.is_empty()),
            // A user id that is not a string: only the JavaScript compares it as it does.
            Some(_) => return Err(Fail::HandBack),
        }
    }

    let watch_thread = match &o.watch {
        None => None,
        Some(w) => match resolve_thread_ts(w) {
            Ok(ts) => Some(ts),
            Err(e) => {
                out::err(&e);
                out::exit(1)
            }
        },
    };
    let f = Filter { thread: o.thread.clone(), watch_thread, me: o.me, my_user_id };

    if let Some(c) = cookie {
        if token.starts_with("xoxc-") && o.rtm && o.since.is_none() && o.timeout.is_none() && !o.exit_on_message {
            let outcome = rtm::tail(api, &mut fmt, token, c, &channel, &f, &mut seen, o.health_line);
            // Say which of the two it was: an RTM that never came up and one
            // that came up and then dropped are different problems.
            out::err(if outcome.connected {
                "RTM connection lost — switching to polling."
            } else {
                "RTM unavailable — switching to polling."
            });
        }
    }

    // The liveness line: a tail that prints nothing is a tail a watcher cannot
    // trust, because silence has to mean "quiet" and not "dead".
    if o.health_line {
        out::out("[tail] live via poll");
    }
    let mut last_health = now_ms();

    let mut first_poll = true;
    let mut last_poll_end = now_ms();
    loop {
        if now_ms() >= deadline {
            return Ok(());
        }
        let mut saw_other = false;
        let elapsed = now_ms() - last_poll_end;
        let paginate = interval > 0.0 && elapsed > interval * 5.0;
        let mut page: Option<String> = None;
        let mut first_page = true;
        let polled = loop {
            let c = match poll_cycle(api, &mut fmt, token, &channel, &cursor, &f, &mut seen, page.as_deref(), cookie) {
                Ok(c) => c,
                Err(e) => break Err(e),
            };
            cursor = c.new_cursor;
            if let (true, true, Some(s), true) = (first_poll, first_page, since, c.lines.is_empty()) {
                out::out(&format!("(no messages in the last {s} — watching for new)"));
            }
            first_page = false;
            for l in &c.lines {
                out::out(l);
            }
            saw_other |= c.emitted_other;
            page = if paginate { c.next_page } else { None };
            if page.is_none() {
                break Ok(());
            }
        };
        match polled {
            Ok(()) => first_poll = false,
            Err(Fail::RateLimit { retry_after, .. }) => {
                out::err(&format!("Warning: Slack rate limit hit — backing off for {}s", js::num_to_string(retry_after)));
                realtime::sleep(retry_after * 1000.0);
                continue;
            }
            Err(e) => return Err(e),
        }
        if o.exit_on_message && saw_other {
            return Ok(());
        }
        if o.health_line && now_ms() - last_health >= HEALTH_INTERVAL_MS {
            out::out("[tail] alive");
            last_health = now_ms();
        }
        last_poll_end = now_ms();
        let remaining = deadline - now_ms();
        if remaining <= 0.0 {
            return Ok(());
        }
        realtime::sleep(interval.min(remaining));
    }
}

mod rtm {
    //! ts/rtm.ts tailRTMImpl: client.boot's WebSocket, three tries, each one
    //! waiting longer than the last. Every attempt says why it ended: a tail
    //! that dies says nothing, and a watcher cannot tell "no messages" from
    //! "the connection is gone".
    use super::{line, str_of, Filter, Seen};
    use crate::api::{Api, Fail};
    use crate::msgfmt::Fmt;
    use crate::ws::{Frame, Ws};
    use crate::{js, out, realtime};
    use serde_json::{json, Value};

    /// What became of the RTM stream: did the socket ever open? The reason
    /// each attempt ended goes to stderr as it happens (ts/rtm.ts RtmOutcome).
    pub struct Outcome {
        /// Did the socket open at any point?
        pub connected: bool,
    }

    /// Why a socket failed, in words the TypeScript runtime can say too. The two
    /// runtimes must agree on the line byte for byte (the parity suite compares
    /// them), and the detail each one has is its own — bun names the URL it
    /// could not reach, the Rust runtime knows the handshake. So the reason is
    /// a shared vocabulary, and the detail that IS the same on both sides (what
    /// Slack answered) is passed through untouched.
    const SOCKET_WOULD_NOT_OPEN: &str = "the socket could not be opened";
    const CONNECTION_CLOSED: &str = "the connection closed";

    /// The first retry waits this long; every later one grows by φ (ts/stream.ts phiDelay).
    const RETRY_BASE_MS: f64 = 2000.0;
    /// The backoff never waits longer than this.
    const RETRY_CAP_MS: f64 = 30_000.0;

    pub fn tail(api: &Api, fmt: &mut Fmt, token: &str, cookie: &str, channel: &str, f: &Filter, seen: &mut Seen, health_line: bool) -> Outcome {
        let mut connected = false;
        for attempt in 0..3 {
            let reason = match api.post_session(token, "client.boot", &[], Some(cookie)) {
                Ok(resp) => match js::get(Some(&resp), "url") {
                    Some(Value::String(url)) if !url.is_empty() => {
                        let (up, why) = stream(fmt, token, url, channel, f, seen, health_line);
                        connected |= up;
                        why
                    }
                    _ => "client.boot returned no WebSocket URL".to_string(),
                },
                Err(Fail::HandBack) if !out::past_hand_back() => out::hand_back(),
                Err(e) => e.message(),
            };
            let more = attempt < 2;
            let wait = if more { realtime::phi_delay(attempt as f64 + 1.0, RETRY_BASE_MS, RETRY_CAP_MS) } else { 0.0 };
            out::err(&format!(
                "RTM attempt {}/3 failed: {reason}{}",
                attempt + 1,
                if more { format!(" — retrying in {:.1}s", wait / 1000.0) } else { String::new() }
            ));
            if !more {
                break;
            }
            realtime::sleep(wait);
        }
        Outcome { connected }
    }

    /// connectAndStream: until the socket closes (or fails to open). Returns
    /// whether it ever opened, and why it ended.
    fn stream(fmt: &mut Fmt, token: &str, url: &str, channel: &str, f: &Filter, seen: &mut Seen, health_line: bool) -> (bool, String) {
        let mut ws = match Ws::connect(url, &[], None) {
            Ok(ws) => ws,
            Err(_) => return (false, SOCKET_WOULD_NOT_OPEN.to_string()),
        };
        out::err_plain("Connected via RTM (experimental).");
        if health_line {
            out::out("[tail] live via rtm");
        }
        let mut last_health = realtime::now_ms();
        loop {
            let data = match ws.read(std::time::Duration::from_secs(60)) {
                // Nothing for a minute: the heartbeat says the tail is still up.
                Ok(None) => {
                    if health_line && realtime::now_ms() - last_health >= super::HEALTH_INTERVAL_MS {
                        out::out("[tail] alive");
                        last_health = realtime::now_ms();
                    }
                    continue;
                }
                Ok(Some(Frame::Text(t))) => t,
                Ok(Some(Frame::Binary(b))) => String::from_utf8_lossy(&b).into_owned(),
                Err(_) => return (true, CONNECTION_CLOSED.to_string()),
            };
            let Ok(data) = serde_json::from_str::<Value>(&data) else { continue };
            if data.is_null() {
                out::err_plain("RTM message error: null is not an object (evaluating 'data.type')");
                continue;
            }
            let kind = str_of(&data, "type");
            if kind == "ping" {
                let id = js::coalesce(js::get(Some(&data), "id"), None).cloned().unwrap_or(json!(0));
                let _ = ws.send(&js::stringify(&json!({ "type": "pong", "reply_to": id })));
                continue;
            }
            if kind != "message" || str_of(&data, "channel") != channel {
                continue;
            }
            let ts = str_of(&data, "ts").to_string();
            if ts.is_empty() || seen.has(&ts) || !f.shows(&data, &ts) {
                continue;
            }
            seen.add(&ts);
            let l = line(fmt, token, &data, None);
            out::out(&l);
        }
    }

    #[cfg(test)]
    mod tests {
        use super::{RETRY_BASE_MS, RETRY_CAP_MS};
        use crate::realtime::phi_delay;

        #[test]
        fn the_retry_wait_grows_and_is_capped() {
            // The first wait is the flat 2 s the RTM used before; the next one grows.
            assert_eq!(phi_delay(1.0, RETRY_BASE_MS, RETRY_CAP_MS), 2000.0);
            assert_eq!(phi_delay(2.0, RETRY_BASE_MS, RETRY_CAP_MS), 3236.0);
            // Never waits longer than the cap, however many attempts there were.
            assert_eq!(phi_delay(30.0, RETRY_BASE_MS, RETRY_CAP_MS), 30_000.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations() {
        assert_eq!(parse_since("10m"), Ok(600.0));
        assert_eq!(parse_since("1.5h"), Ok(5400.0));
        assert_eq!(parse_since("007s"), Ok(7.0));
        assert_eq!(parse_since("2d"), Ok(172800.0));
        for bad in ["", "m", "1", "1.m", ".5m", "1 m", "-1m", "1w", "１m", "1e3s"] {
            assert_eq!(parse_since(bad), Err(format!("Invalid --since format: \"{bad}\" (expected e.g. 10m, 2h, 1d)")), "{bad}");
        }
    }

    #[test]
    fn thread_refs() {
        assert_eq!(resolve_thread_ts("1700000000.000100"), Ok("1700000000.000100".into()));
        assert_eq!(resolve_thread_ts("1700000000000100"), Ok("1700000000.000100".into()));
        assert_eq!(resolve_thread_ts("https://acme.slack.com/archives/C1/p1700000000000200?thread_ts=1700000000.000100&cid=C1"), Ok("1700000000.000100".into()));
        assert!(resolve_thread_ts("x").is_err());
        assert!(resolve_thread_ts("https://slack.com/x").is_err());
    }

    #[test]
    fn seen_forgets_the_oldest_past_1000() {
        let mut s = Seen::default();
        for i in 0..1001 {
            s.add(&i.to_string());
        }
        assert!(!s.has("0"));
        assert!(s.has("1") && s.has("1000"));
    }
}
