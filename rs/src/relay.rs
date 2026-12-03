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

use crate::realtime;
use crate::ws::{base64url, Frame, Ws};
use crate::js;
use serde_json::{json, Value};
use std::io::Read;
use std::time::Duration;

pub const WS_PROTOCOL: &str = "slack-hub-relay.v1";
pub const LEGACY_WS_PROTOCOL: &str = "slack-term-relay.v1";
/// Received-but-unacked bells that trigger an ack at once.
const ACK_EVERY: f64 = 32.0;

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

/// ts/relay.ts resumeQuery.
fn resume_query(after: &Cursor) -> String {
    let epoch = match &after.epoch {
        Some(e) if js::truthy(Some(e)) => format!("&epoch={}", encode_uri_component(&js::to_string(Some(e)))),
        _ => String::new(),
    };
    format!("?after={}{epoch}", js::to_string(Some(&after.seq)))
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
/// cases).
fn json_error(text: &str) -> String {
    let t = text.trim_start_matches([' ', '\t', '\n', '\r']);
    match t.chars().next() {
        None => "JSON Parse error: Unexpected EOF".into(),
        Some(c) if c.is_ascii_alphabetic() => {
            let word: String = t.chars().take_while(|c| c.is_ascii_alphanumeric()).collect();
            format!("JSON Parse error: Unexpected identifier \"{word}\"")
        }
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
    base: String,
    token: String,
    idle: Duration,
    transport: Transport,
    ping: Duration,
    ack_delay: Duration,
}

impl Subscriber {
    /// ts/relay.ts relaySubscriber(baseUrl, token, 70 s): trailing slashes off.
    pub fn new(base_url: &str, token: &str, transport: Transport) -> Subscriber {
        Subscriber {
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
    fn ws(&self, after: &Cursor, on: &mut dyn FnMut(Event) -> bool) -> Result<bool, Failed> {
        if realtime::stopped().is_some() {
            return Ok(true);
        }
        let base = if self.base.get(..4).is_some_and(|h| h.eq_ignore_ascii_case("http")) { format!("ws{}", &self.base[4..]) } else { self.base.clone() };
        let url = format!("{base}/ws{}", resume_query(after));
        let protocols = [WS_PROTOCOL.to_string(), LEGACY_WS_PROTOCOL.to_string(), format!("bearer.{}", base64url(&self.token))];
        let Ok(mut ws) = Ws::connect(&url, &protocols, Some(self.idle)) else { return Ok(false) };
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
    fn sse(&self, after: &Cursor, on: &mut dyn FnMut(Event) -> bool) -> Result<(), Failed> {
        let url = format!("{}/stream{}", self.base, resume_query(after));
        let parsed = reqwest::Url::parse(&url);
        match parsed.as_ref().map(|u| u.scheme()) {
            Err(_) => return Err(Failed::Other("fetch() URL is invalid".into())),
            Ok("http" | "https") => {}
            Ok(_) => return Err(Failed::Other("protocol must be http:, https: or s3:".into())),
        }
        let client = reqwest::blocking::Client::builder().timeout(self.idle).build().map_err(|e| Failed::Other(e.to_string()))?;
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
        assert_eq!(resume_query(&Cursor { seq: json!(4), epoch: Some(json!("e 1/ü")) }), "?after=4&epoch=e%201%2F%C3%BC");
        assert_eq!(resume_query(&Cursor { seq: json!(0), epoch: None }), "?after=0");
        assert_eq!(resume_query(&Cursor { seq: json!(2), epoch: Some(json!("")) }), "?after=2");
    }

    #[test]
    fn transports() {
        assert!(transport(Some("sse")) == Transport::Sse);
        assert!(transport(Some("websocket")) == Transport::WebSocket);
        assert!(transport(Some("WS")) == Transport::Auto);
        assert!(transport(None) == Transport::Auto);
    }
}
