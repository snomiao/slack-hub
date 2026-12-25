//! The slack-hub relay's client (ts/relay.ts relaySubscriber): doorbells —
//! `{channel, ts, thread_ts}`, never text — over a WebSocket to `/ws`
//! (subprotocols `slack-hub-relay.v1`, `slack-term-relay.v1` and
//! `bearer.<base64url(token)>`, a "ping" every 25 s, acks batched: at 32
//! unacked bells or 100 ms after the first), falling back to Server-Sent
//! Events from `/stream` when the socket never opens. `SLACK_RELAY_TRANSPORT`
//! (websocket / sse) pins one.
//!
//! `subscribe` blocks the thread it runs on (`slack stream` gives it one)
//! and hands each hello and bell to `on`; it returns when the server ends
//! the stream normally, `on` hangs up, or the process is stopping, and fails
//! as the TypeScript's promise rejects, with its message.
//!
//! Versions (sdk/version.ts): the query of /ws and /stream carries this
//! slack-hub's version and relay protocol; the relay's hello and /health
//! carry its own, and `notice` compares them as sdk/client.ts relayNotice.

use crate::config::Env;
use crate::netenv;
use crate::package;
use crate::realtime;
use crate::ws::{base64url, Frame, Ws};
use crate::js;
use serde_json::{json, Value};
use std::cmp::Ordering;
use std::io::Read;
use std::sync::OnceLock;
use std::time::Duration;

pub const WS_PROTOCOL: &str = "slack-hub-relay.v1";
pub const LEGACY_WS_PROTOCOL: &str = "slack-term-relay.v1";
/// Received-but-unacked bells that trigger an ack at once.
const ACK_EVERY: f64 = 32.0;
/// sdk/version.ts RELAY_PROTOCOL: raised whenever the relay's behaviour on
/// the wire changes incompatibly; a relay that reports none speaks 1.
pub const RELAY_PROTOCOL: u32 = 1;
/// ts/relay.ts UPDATE_CLI: how a notice tells the user to update the CLI.
pub const UPDATE_CLI: &str = "update this one: slack upgrade";
/// A relay is the slack-hub dependency of the app that mounts it.
const UPDATE_RELAY: &str = "update the relay: install slack-hub@latest in the app that mounts it, then redeploy";

/// This slack-hub's version, as the TypeScript's sdk/version.ts has it (and
/// `slack --version` reads it): the installed package's package.json, which a
/// release stamps, else the package.json this binary was built from. Read
/// once, so a background update of the package does not change it.
pub fn version() -> &'static str {
    static VERSION: OnceLock<String> = OnceLock::new();
    VERSION.get_or_init(|| {
        let of = |text: &str| -> Option<String> {
            let v = serde_json::from_str::<Value>(text).ok()?.get("version")?.as_str()?.to_string();
            (!v.is_empty()).then_some(v)
        };
        package::package_root()
            .and_then(|root| std::fs::read_to_string(root.join("package.json")).ok())
            .and_then(|text| of(&text))
            .or_else(|| of(include_str!("../../package.json")))
            .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string())
    })
}

/// `1.2.3`, `v1.2.3`, `1.2.3-beta.4`, `1.2.3+build` (at most 64 characters):
/// its numbers and pre-release identifiers (sdk/client.ts parseVersion).
fn parse_version(v: &str) -> Option<(Vec<&str>, Vec<&str>)> {
    let ident = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-');
    if v.len() > 64 {
        return None;
    }
    let v = v.strip_prefix('v').unwrap_or(v);
    let (v, build) = v.split_once('+').map_or((v, None), |(a, b)| (a, Some(b)));
    if build.is_some_and(|b| !ident(b)) {
        return None;
    }
    let (core, pre) = v.split_once('-').map_or((v, None), |(a, b)| (a, Some(b)));
    if pre.is_some_and(|p| !ident(p)) {
        return None;
    }
    let core: Vec<&str> = core.split('.').collect();
    if core.iter().any(|c| c.is_empty() || !c.bytes().all(|b| b.is_ascii_digit())) {
        return None;
    }
    Some((core, pre.map_or_else(Vec::new, |p| p.split('.').collect())))
}

/// Two runs of digits by value, leading zeros aside.
fn compare_digits(a: &str, b: &str) -> Ordering {
    let trim = |s: &str| -> String {
        let t = s.trim_start_matches('0');
        if t.is_empty() { "0".into() } else { t.into() }
    };
    let (x, y) = (trim(a), trim(b));
    x.len().cmp(&y.len()).then_with(|| x.cmp(&y))
}

/// Semver precedence (sdk/client.ts compareVersions): Equal when the same or
/// when either cannot be read.
fn compare_versions(a: &str, b: &str) -> Ordering {
    let (Some((xc, xp)), Some((yc, yp))) = (parse_version(a), parse_version(b)) else { return Ordering::Equal };
    for i in 0..xc.len().max(yc.len()) {
        let c = compare_digits(xc.get(i).copied().unwrap_or("0"), yc.get(i).copied().unwrap_or("0"));
        if c != Ordering::Equal {
            return c;
        }
    }
    // A pre-release comes before its release.
    if xp.is_empty() || yp.is_empty() {
        return yp.len().cmp(&xp.len());
    }
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    for i in 0..xp.len().max(yp.len()) {
        let (Some(p), Some(q)) = (xp.get(i), yp.get(i)) else {
            return if xp.get(i).is_none() { Ordering::Less } else { Ordering::Greater };
        };
        let c = match (digits(p), digits(q)) {
            (true, true) => compare_digits(p, q),
            (true, false) => Ordering::Less,
            (false, true) => Ordering::Greater,
            (false, false) => p.cmp(q),
        };
        if c != Ordering::Equal {
            return c;
        }
    }
    Ordering::Equal
}

/// sdk/client.ts relayNotice as the CLI calls it (`update` UPDATE_CLI, and
/// `older` for `slack relay health`): the relay's version and protocol, from
/// its hello or its /health, against this slack-hub's.
pub fn notice(relay: &Value, older: bool) -> Option<String> {
    notice_for(relay, older, version(), RELAY_PROTOCOL)
}

fn notice_for(relay: &Value, older: bool, ours: &str, our_protocol: u32) -> Option<String> {
    let raw = js::get(Some(relay), "version");
    let version = raw.and_then(Value::as_str).filter(|v| parse_version(v).is_some());
    let protocol = match js::get(Some(relay), "protocol") {
        None => Some(1.0),
        Some(Value::Number(n)) => n.as_f64(),
        Some(_) => None,
    };
    if let Some(p) = protocol.filter(|p| p.fract() == 0.0 && (1.0..=9_007_199_254_740_991.0).contains(p) && *p != f64::from(our_protocol)) {
        let runs = version.map_or(String::new(), |v| format!(" (slack-hub {v})"));
        let fix = if p > f64::from(our_protocol) { UPDATE_CLI } else { UPDATE_RELAY };
        return Some(format!("the relay{runs} speaks relay protocol {}, this slack-hub {ours} speaks {our_protocol} — {fix}", js::num_to_string(p)));
    }
    if older && raw.is_none() {
        return Some(format!("the relay does not report its version, so it is older than this slack-hub ({ours}) — {UPDATE_RELAY}"));
    }
    match version {
        Some(v) if older && compare_versions(v, ours) == Ordering::Less => {
            Some(format!("the relay runs slack-hub {v}, older than this one ({ours}) — {UPDATE_RELAY}"))
        }
        _ => None,
    }
}

/// What the relay said.
pub enum Event {
    /// The first frame of a connection, without `type`, with `via`.
    Hello(Value),
    /// A bell and its seq.
    Bell(f64, Value),
}

/// Why a subscription ended badly.
pub enum Failed {
    /// RelayAuthError: the relay refused the token.
    Auth(String),
    Other(String),
}

/// Where to resume: `seq` (any JSON value the relay sent) in `epoch`'s numbering.
#[derive(Clone, Debug)]
pub struct Cursor {
    pub seq: Value,
    pub epoch: Option<Value>,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Transport {
    Auto,
    WebSocket,
    Sse,
}

/// ts/relay.ts relayTransport.
pub fn transport(v: Option<&str>) -> Transport {
    match v {
        Some("websocket") => Transport::WebSocket,
        Some("sse") => Transport::Sse,
        _ => Transport::Auto,
    }
}

/// `encodeURIComponent`.
pub fn encode_uri_component(s: &str) -> String {
    let mut o = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')' => o.push(b as char),
            _ => o.push_str(&format!("%{b:02X}")),
        }
    }
    o
}

/// ts/relay.ts resumeQuery: where to resume (nowhere: the relay's live
/// bells only), then this slack-hub's version and relay protocol.
fn resume_query(after: Option<&Cursor>) -> String {
    let Some(after) = after else { return format!("?version={}&protocol={RELAY_PROTOCOL}", encode_uri_component(version())) };
    let epoch = match &after.epoch {
        Some(e) if js::truthy(Some(e)) => format!("&epoch={}", encode_uri_component(&js::to_string(Some(e)))),
        _ => String::new(),
    };
    format!("?after={}{epoch}&version={}&protocol={RELAY_PROTOCOL}", js::to_string(Some(&after.seq)), encode_uri_component(version()))
}

/// `Number(v)` for what a JSON value holds (a bell's seq).
fn number(v: &Value) -> f64 {
    match v {
        Value::Number(n) => n.as_f64().unwrap_or(f64::NAN),
        Value::String(s) => js::string_to_number(s),
        Value::Bool(b) => f64::from(u8::from(*b)),
        Value::Null => 0.0,
        _ => f64::NAN,
    }
}

/// How JavaScriptCore's JSON.parse words what it cannot read (the common
/// cases: what a bell, a hello or a hand-edited file holds).
pub(crate) fn json_error(text: &str) -> String {
    let ws = [' ', '\t', '\n', '\r'];
    let t = text.trim_start_matches(ws);
    match t.chars().next() {
        None => "JSON Parse error: Unexpected EOF".into(),
        Some(c) if c.is_ascii_alphabetic() => {
            let word: String = t.chars().take_while(|c| c.is_ascii_alphanumeric()).collect();
            format!("JSON Parse error: Unexpected identifier \"{word}\"")
        }
        Some('{') => match t[1..].trim_start_matches(ws).chars().next() {
            Some('\'') => "JSON Parse error: Single quotes (') are not allowed in JSON".into(),
            Some('}') => "JSON Parse error: Unable to parse JSON string".into(),
            _ => "JSON Parse error: Expected '}'".into(),
        },
        Some('[') if t[1..].trim_start_matches(ws).is_empty() => "JSON Parse error: Unexpected EOF".into(),
        Some('"') if !t[1..].contains('"') => "JSON Parse error: Unterminated string".into(),
        Some(c) => format!("JSON Parse error: Unrecognized token '{c}'"),
    }
}

/// A fetch that failed, in bun's words.
fn fetch_error(e: &reqwest::Error, url: &str) -> String {
    let mut chain = String::new();
    let mut src: Option<&dyn std::error::Error> = Some(e);
    while let Some(s) = src {
        chain.push_str(&s.to_string());
        chain.push('\n');
        src = s.source();
    }
    if chain.contains("dns error") || chain.contains("failed to lookup address") {
        let host = reqwest::Url::parse(url).ok().and_then(|u| u.host_str().map(str::to_string)).unwrap_or_default();
        return format!("getaddrinfo ENOTFOUND {host}");
    }
    if e.is_connect() {
        return "Unable to connect. Is the computer able to access the url?".into();
    }
    "The socket connection was closed unexpectedly. For more information, pass `verbose: true` in the second argument to fetch()".into()
}

pub struct Subscriber {
    /// Proxies and certificates (netenv.rs).
    env: Env,
    base: String,
    token: String,
    idle: Duration,
    transport: Transport,
    ping: Duration,
    ack_delay: Duration,
}

impl Subscriber {
    /// ts/relay.ts relaySubscriber(baseUrl, token, 70 s): trailing slashes off.
    pub fn new(env: Env, base_url: &str, token: &str, transport: Transport) -> Subscriber {
        Subscriber {
            env,
            base: base_url.trim_end_matches('/').to_string(),
            token: token.to_string(),
            idle: Duration::from_millis(70_000),
            transport,
            ping: Duration::from_millis(25_000),
            ack_delay: Duration::from_millis(100),
        }
    }

    /// One subscription from `after`. `on` returns false to hang up (the
    /// stream's backlog is full).
    pub fn subscribe(&self, after: &Cursor, on: &mut dyn FnMut(Event) -> bool) -> Result<(), Failed> {
        self.subscribe_from(Some(after), on)
    }

    /// `subscribe(after, …)` with `after` possibly `undefined` (`slack ask
    /// --watch`: no cursor, the bells from now on).
    pub fn subscribe_from(&self, after: Option<&Cursor>, on: &mut dyn FnMut(Event) -> bool) -> Result<(), Failed> {
        if self.transport != Transport::Sse {
            if self.ws(after, on)? || realtime::stopped().is_some() {
                return Ok(());
            }
            if self.transport == Transport::WebSocket {
                return Err(Failed::Other("relay: WebSocket connection failed".into()));
            }
        }
        self.sse(after, on)
    }

    fn idle_text(&self) -> String {
        format!("relay: no data for {}s", js::num_to_string(realtime::js_round(self.idle.as_millis() as f64 / 1000.0)))
    }

    /// wsSubscribe: `Ok(true)` once it has been open, `Ok(false)` when it
    /// never opened (the caller falls back to SSE).
    fn ws(&self, after: Option<&Cursor>, on: &mut dyn FnMut(Event) -> bool) -> Result<bool, Failed> {
        if realtime::stopped().is_some() {
            return Ok(true);
        }
        let base = if self.base.get(..4).is_some_and(|h| h.eq_ignore_ascii_case("http")) { format!("ws{}", &self.base[4..]) } else { self.base.clone() };
        let url = format!("{base}/ws{}", resume_query(after));
        let protocols = [WS_PROTOCOL.to_string(), LEGACY_WS_PROTOCOL.to_string(), format!("bearer.{}", base64url(&self.token))];
        let Ok(mut ws) = Ws::connect(&self.env, &url, &protocols, self.idle) else { return Ok(false) };
        let now = realtime::now_ms;
        let ms = |d: Duration| d.as_millis() as f64;
        let mut idle_at = now() + ms(self.idle);
        let mut ping_at = now() + ms(self.ping);
        let mut ack_at: Option<f64> = None;
        let (mut last, mut acked) = (0f64, 0f64);
        let ack = |ws: &mut Ws, last: f64, acked: &mut f64| {
            if last <= *acked {
                return;
            }
            *acked = last;
            let _ = ws.send(&js::stringify(&json!({ "type": "ack", "seq": last })));
        };
        loop {
            if realtime::stopped().is_some() {
                ws.close(1000);
                return Ok(true);
            }
            let t = now();
            if ack_at.is_some_and(|a| t >= a) {
                ack_at = None;
                ack(&mut ws, last, &mut acked);
            }
            if t >= ping_at {
                ping_at += ms(self.ping);
                let _ = ws.send("ping");
            }
            if t >= idle_at {
                ws.close(1000);
                return Err(Failed::Other(self.idle_text()));
            }
            let next = [Some(idle_at), Some(ping_at), ack_at, Some(t + 250.0)].into_iter().flatten().fold(f64::INFINITY, f64::min);
            let data = match ws.read(Duration::from_millis((next - t).max(1.0) as u64)) {
                Ok(None) => continue,
                Ok(Some(f)) => {
                    idle_at = now() + ms(self.idle);
                    match f {
                        Frame::Text(t) if t != "pong" => t,
                        _ => continue,
                    }
                }
                Err(c) if c.code == 1000 => return Ok(true),
                Err(c) => {
                    let reason = if c.reason.is_empty() { String::new() } else { format!(" {}", c.reason) };
                    return Err(Failed::Other(format!("relay: WebSocket closed ({}{reason})", c.code)));
                }
            };
            let Ok(m) = serde_json::from_str::<Value>(&data) else {
                ws.close(1000);
                return Err(Failed::Other(json_error(&data)));
            };
            let kind = js::get(Some(&m), "type");
            if kind == Some(&json!("hello")) {
                let mut h = m.as_object().cloned().unwrap_or_default();
                h.shift_remove("type");
                let seq = h.get("seq").map_or(f64::NAN, number);
                last = seq;
                acked = seq;
                h.insert("via".into(), json!("websocket"));
                if !on(Event::Hello(Value::Object(h))) {
                    ws.close(1000);
                    return Ok(true);
                }
            } else if kind == Some(&json!("bell")) {
                let Some(seq) = js::get(Some(&m), "seq").filter(|s| s.is_number()).and_then(Value::as_f64) else { continue };
                let bell = js::get(Some(&m), "bell").cloned().unwrap_or(Value::Null);
                if !on(Event::Bell(seq, bell)) {
                    ws.close(1000);
                    return Ok(true);
                }
                last = last.max(seq);
                if last - acked >= ACK_EVERY {
                    ack_at = None;
                    ack(&mut ws, last, &mut acked);
                } else if ack_at.is_none() {
                    ack_at = Some(now() + ms(self.ack_delay));
                }
            }
        }
    }

    /// sseSubscriber: GET /stream, read until the server ends it.
    fn sse(&self, after: Option<&Cursor>, on: &mut dyn FnMut(Event) -> bool) -> Result<(), Failed> {
        let url = format!("{}/stream{}", self.base, resume_query(after));
        let parsed = reqwest::Url::parse(&url);
        match parsed.as_ref().map(|u| u.scheme()) {
            Err(_) => return Err(Failed::Other("fetch() URL is invalid".into())),
            Ok("http" | "https") => {}
            Ok(_) => return Err(Failed::Other("protocol must be http:, https: or s3:".into())),
        }
        if let Some(why) = netenv::proxy_problem(&self.env, &url) {
            return Err(Failed::Other(format!("relay: {why}")));
        }
        let _timers = netenv::timers();
        let client = netenv::client(&self.env, self.idle, 20).map_err(|e| Failed::Other(e.to_string()))?;
        let res = client
            .get(&url)
            .header("authorization", format!("Bearer {}", self.token))
            .header("accept", "text/event-stream")
            .send()
            .map_err(|e| if e.is_timeout() { Failed::Other(self.idle_text()) } else { Failed::Other(fetch_error(&e, &url)) })?;
        let status = res.status().as_u16();
        if status == 401 {
            return Err(Failed::Auth("relay rejected the token (401)".into()));
        }
        if !(200..300).contains(&status) {
            return Err(Failed::Other(format!("relay: HTTP {status}")));
        }
        let mut res = res;
        let mut bytes: Vec<u8> = Vec::new();
        let mut buf = String::new();
        let mut chunk = [0u8; 16384];
        loop {
            let n = match res.read(&mut chunk) {
                Ok(0) => return Ok(()),
                Ok(n) => n,
                Err(_) if realtime::stopped().is_some() => return Ok(()),
                Err(e) if e.kind() == std::io::ErrorKind::TimedOut || e.to_string().contains("timed out") => return Err(Failed::Other(self.idle_text())),
                Err(_) => return Err(Failed::Other("The socket connection was closed unexpectedly. For more information, pass `verbose: true` in the second argument to fetch()".into())),
            };
            // TextDecoder with { stream: true }: a character split across chunks waits.
            bytes.extend_from_slice(&chunk[..n]);
            let valid = match std::str::from_utf8(&bytes) {
                Ok(_) => bytes.len(),
                Err(e) if e.error_len().is_none() => e.valid_up_to(),
                Err(_) => bytes.len(),
            };
            buf.push_str(&String::from_utf8_lossy(&bytes[..valid]));
            bytes.drain(..valid);
            buf = buf.replace("\r\n", "\n");
            let mut frames = Vec::new();
            buf = parse_sse(&buf, &mut |event, data, id| frames.push((event, data, id)));
            for (event, data, id) in frames {
                let Ok(j) = serde_json::from_str::<Value>(&data) else { return Err(Failed::Other(json_error(&data))) };
                let go = if event == "hello" {
                    let mut h = match &j {
                        Value::Object(o) => o.clone(),
                        _ => serde_json::Map::new(),
                    };
                    h.insert("via".into(), json!("sse"));
                    on(Event::Hello(Value::Object(h)))
                } else if let (true, Some(id)) = (event == "bell", id) {
                    on(Event::Bell(js::string_to_number(&id), j))
                } else {
                    true
                };
                if !go || realtime::stopped().is_some() {
                    return Ok(());
                }
            }
        }
    }
}

/// ts/relay.ts parseSse: the frames out of a growing buffer; the unparsed
/// tail back.
pub fn parse_sse(buf: &str, emit: &mut dyn FnMut(String, String, Option<String>)) -> String {
    let mut rest = buf;
    while let Some(i) = rest.find("\n\n") {
        let frame = &rest[..i];
        rest = &rest[i + 2..];
        let mut event = "message".to_string();
        let mut id = None;
        let mut data: Vec<&str> = Vec::new();
        for line in frame.split('\n') {
            if line.is_empty() || line.starts_with(':') {
                continue;
            }
            let (field, value) = match line.find(':') {
                Some(c) => (&line[..c], line[c + 1..].strip_prefix(' ').unwrap_or(&line[c + 1..])),
                None => (line, ""),
            };
            match field {
                "event" => event = value.to_string(),
                "data" => data.push(value),
                "id" => id = Some(value.to_string()),
                _ => {}
            }
        }
        if !data.is_empty() {
            emit(event, data.join("\n"), id);
        }
    }
    rest.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sse_frames_as_the_typescript_parses_them() {
        let mut got = Vec::new();
        let rest = parse_sse(": keepalive\n\nevent: hello\ndata: {\"seq\":1}\n\nid: 3\nevent: bell\ndata:a\ndata: b\n\ndata: tail", &mut |e, d, i| got.push((e, d, i)));
        assert_eq!(got, [("hello".into(), "{\"seq\":1}".into(), None), ("bell".into(), "a\nb".into(), Some("3".into()))]);
        assert_eq!(rest, "data: tail");
    }

    #[test]
    fn resume_queries() {
        let v = format!("&version={}&protocol=1", encode_uri_component(version()));
        assert_eq!(resume_query(Some(&Cursor { seq: json!(4), epoch: Some(json!("e 1/ü")) })), format!("?after=4&epoch=e%201%2F%C3%BC{v}"));
        assert_eq!(resume_query(Some(&Cursor { seq: json!(0), epoch: None })), format!("?after=0{v}"));
        assert_eq!(resume_query(Some(&Cursor { seq: json!(2), epoch: Some(json!("")) })), format!("?after=2{v}"));
        assert_eq!(resume_query(None), format!("?{}", &v[1..]));
    }

    #[test]
    fn versions_compare_as_semver() {
        use Ordering::*;
        let long = "1".repeat(65);
        for (a, b, want) in [
            ("2.4.0", "2.5.0", Less), ("2.10.0", "2.9.9", Greater), ("v2.5.0", "2.5", Equal), ("2.5.0", "2.5.0+build.1", Equal),
            ("2.5.0-rc.1", "2.5.0", Less), ("2.5.0-rc.2", "2.5.0-rc.10", Less), ("2.5.0-rc", "2.5.0-rc.1", Less),
            ("2.5.0-1", "2.5.0-alpha", Less), ("2.5.0-beta", "2.5.0-alpha", Greater), ("007.0.0", "7.0.0", Equal),
            ("dev", "1.0.0", Equal), ("1.0.0", "", Equal), ("1..0", "1.0.0", Equal), (long.as_str(), "1.0.0", Equal),
        ] {
            assert_eq!(compare_versions(a, b), want, "{a} vs {b}");
        }
    }

    #[test]
    fn notices_as_the_typescript_words_them() {
        let n = |relay: Value, older: bool| notice_for(&relay, older, "2.5.0", 1);
        // An old relay (nothing reported) speaks protocol 1: nothing to say, unless asked about age.
        assert_eq!(n(json!({ "seq": 1 }), false), None);
        assert_eq!(n(json!({ "ok": true }), true).as_deref(), Some("the relay does not report its version, so it is older than this slack-hub (2.5.0) — update the relay: install slack-hub@latest in the app that mounts it, then redeploy"));
        assert_eq!(n(json!({ "version": "2.5.0", "protocol": 1 }), true), None);
        assert_eq!(n(json!({ "version": "2.6.0", "protocol": 1 }), true), None);
        assert_eq!(n(json!({ "version": "2.4.1", "protocol": 1 }), false), None);
        assert_eq!(n(json!({ "version": "2.4.1", "protocol": 1 }), true).as_deref(), Some("the relay runs slack-hub 2.4.1, older than this one (2.5.0) — update the relay: install slack-hub@latest in the app that mounts it, then redeploy"));
        assert_eq!(n(json!({ "version": "3.0.0", "protocol": 2.0 }), false).as_deref(), Some("the relay (slack-hub 3.0.0) speaks relay protocol 2, this slack-hub 2.5.0 speaks 1 — update this one: slack upgrade"));
        assert_eq!(notice_for(&json!({ "version": "2.5.0" }), false, "3.0.0", 2).as_deref(), Some("the relay (slack-hub 2.5.0) speaks relay protocol 1, this slack-hub 3.0.0 speaks 2 — update the relay: install slack-hub@latest in the app that mounts it, then redeploy"));
        // What does not read as a version or a protocol is neither shown nor compared.
        assert_eq!(n(json!({ "version": "\u{1b}[2J", "protocol": 3 }), false).as_deref(), Some("the relay speaks relay protocol 3, this slack-hub 2.5.0 speaks 1 — update this one: slack upgrade"));
        for p in [json!(0), json!(-2), json!(1.5), json!("2"), Value::Null, json!(9_007_199_254_740_992.0)] {
            assert_eq!(n(json!({ "version": "x", "protocol": p }), true), None);
        }
    }

    #[test]
    fn transports() {
        assert!(transport(Some("sse")) == Transport::Sse);
        assert!(transport(Some("websocket")) == Transport::WebSocket);
        assert!(transport(Some("WS")) == Transport::Auto);
        assert!(transport(None) == Transport::Auto);
    }
}
