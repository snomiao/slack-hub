//! The Slack Web API as ts/slack.ts calls it: the same request, the same
//! errors (their text carries the query string), the same rate-limit waiting.
//!
//! A request that gets no answer, or an answer that is not JSON, fails with
//! the TypeScript's own words (ts/slack.ts fetchOrSay, jsonOrSay). An answer
//! that is JSON to bun but not to serde (a lone surrogate escape, a number
//! past f64) is read as `js::parse_json` reads it; a `null` answer is the
//! TypeError bun throws at `body.ok`, in bun's words. A redirect is followed
//! as fetch follows it (the Authorization and Cookie headers dropped on the
//! way to another origin, a 301/302/303 POST sent on as a GET; see `raw`).
//! A URL fetch answers itself is answered as bun's fetch does: a `file:`
//! URL with the file (HTTP 200; one that cannot be read is a body cut off),
//! a `data:` URL with its data; any other scheme is "no answer".
//!
//! Header values go out as bun's fetch sends them: a character up to U+00FF
//! as one byte (latin1), and one past it makes fetch throw before sending
//! (fetchOrSay's "no answer").

use crate::config::{Config, Env};
use crate::{js, out};
use reqwest::blocking::Response;
use reqwest::header::HeaderMap;
use serde_json::Value;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

pub enum Fail {
    /// An Error with this message.
    Error(String),
    /// ts/slack.ts RateLimitError.
    RateLimit { retry_after: f64, method: String },
}

impl Fail {
    /// `e.message`.
    pub fn message(&self) -> String {
        match self {
            Fail::Error(m) => m.clone(),
            Fail::RateLimit { retry_after, method } => format!("Slack rate limited on {method} — retry after {}s", js::num_to_string(*retry_after)),
        }
    }
}

pub type Res = Result<Value, Fail>;

/// How a request goes out: a GET, or a POST with this body (and, for
/// agentPost, the moment its `AbortSignal.timeout` fires).
enum How {
    Get,
    Post { content_type: &'static str, body: String, deadline: Option<std::time::Instant> },
}

/// What ts/slack.ts authScopes returns: each field `?? ""` (any JSON value
/// Slack sent), and the scopes header split on commas.
#[allow(dead_code)] // shared infrastructure: no native command uses it yet (P5 onwards will)
pub struct AuthScopes {
    pub user_id: Value,
    pub user: Value,
    pub bot_id: Value,
    pub team: Value,
    pub url: Value,
    pub scopes: Vec<String>,
}

/// A response as raw_get and raw_post give it.
pub struct Raw {
    pub status: u16,
    /// `res.statusText` (see `status_text`). Always `Some`.
    pub reason: Option<String>,
    /// The body, whole (raw_get); raw_post does not read it, as uploadFile
    /// does not.
    pub body: Vec<u8>,
    /// The Content-Encoding header: bun's fetch decodes such a body, so the
    /// bytes the JavaScript gets are not these (rs/src/files.rs decodes them).
    pub encoding: Option<String>,
}

impl Raw {
    /// `res.ok`.
    pub fn ok(&self) -> bool {
        (200..=299).contains(&self.status)
    }
}

/// An answer as fetch gives it, its body read: `Err` when it could not be
/// read whole, with the error bun throws reading it where that is known (a
/// file's).
struct Answer {
    status: u16,
    headers: HeaderMap,
    reason: String,
    body: Result<Vec<u8>, Option<String>>,
}

impl Answer {
    /// A network answer; its body read when `read`.
    fn from_response(res: Response, read: bool) -> Answer {
        let (status, headers, reason) = (res.status().as_u16(), res.headers().clone(), status_text(&res));
        let body = if read { res.bytes().map(|b| b.to_vec()).map_err(|_| None) } else { Ok(Vec::new()) };
        Answer { status, headers, reason, body }
    }

    /// What bun's fetch answers without the network: a `file:` URL's file
    /// (status 200, the body unreadable when the file is), a `data:` URL's
    /// data; `Some(Err)` where fetch throws (a `data:` URL it cannot decode),
    /// `None` for any other URL.
    fn local(url: &str) -> Option<Result<Answer, ()>> {
        let u = reqwest::Url::parse(url).ok()?;
        let ok = |body: Result<Vec<u8>, Option<String>>| Answer { status: 200, headers: HeaderMap::new(), reason: "OK".into(), body };
        match u.scheme() {
            "file" => Some(Ok(ok(match u.to_file_path() {
                Ok(p) => std::fs::read(&p).map_err(|e| Some(fs_error(&e, &p.display().to_string()))),
                Err(()) => Err(None),
            }))),
            "data" => Some(data_url(url).map(|b| ok(Ok(b)))),
            _ => None,
        }
    }
}

/// The error bun throws when a file cannot be opened, in its words.
fn fs_error(e: &std::io::Error, path: &str) -> String {
    let (code, text) = match e.kind() {
        std::io::ErrorKind::NotFound => ("ENOENT", "no such file or directory"),
        std::io::ErrorKind::PermissionDenied => ("EACCES", "permission denied"),
        std::io::ErrorKind::IsADirectory => ("EISDIR", "illegal operation on a directory"),
        _ => return format!("{e}, open '{path}'"),
    };
    format!("{code}: {text}, open '{path}'")
}

/// The bytes of a `data:` URL (the fetch standard's data: URL processor):
/// what follows the first comma, percent-decoded, and base64-decoded when
/// the part before it ends in `;base64`.
fn data_url(url: &str) -> Result<Vec<u8>, ()> {
    let rest = &url[url.find(':').ok_or(())? + 1..];
    let rest = rest.split_once('#').map_or(rest, |(a, _)| a);
    let (meta, data) = rest.split_once(',').ok_or(())?;
    let mut bytes = Vec::new();
    let b = data.as_bytes();
    let mut i = 0;
    while i < b.len() {
        let hex = |c: u8| (c as char).to_digit(16);
        match (b[i], b.get(i + 1).copied().and_then(hex), b.get(i + 2).copied().and_then(hex)) {
            (b'%', Some(h), Some(l)) => {
                bytes.push((h * 16 + l) as u8);
                i += 3;
            }
            (c, _, _) => {
                bytes.push(c);
                i += 1;
            }
        }
    }
    let base64 = meta.trim_end_matches([' ', '\t', '\n', '\r', '\x0c']).to_ascii_lowercase().ends_with(";base64");
    if !base64 {
        return Ok(bytes);
    }
    // forgiving-base64 decode.
    let mut s: Vec<u8> = bytes.into_iter().filter(|c| !matches!(c, b' ' | b'\t' | b'\n' | b'\r' | b'\x0c')).collect();
    if s.len() % 4 == 0 && s.ends_with(b"==") {
        s.truncate(s.len() - 2);
    } else if s.len() % 4 == 0 && s.ends_with(b"=") {
        s.truncate(s.len() - 1);
    }
    if s.len() % 4 == 1 {
        return Err(());
    }
    let val = |c: u8| match c {
        b'A'..=b'Z' => Some(c - b'A'),
        b'a'..=b'z' => Some(c - b'a' + 26),
        b'0'..=b'9' => Some(c - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    };
    let mut out = Vec::new();
    let (mut acc, mut n) = (0u32, 0);
    for c in s {
        acc = (acc << 6) | u32::from(val(c).ok_or(())?);
        n += 6;
        if n >= 8 {
            n -= 8;
            out.push((acc >> n) as u8);
        }
    }
    Ok(out)
}

/// `res.status === 429`: a RateLimitError with Retry-After (default 60).
fn rate_limited(res: &Answer, method: &str) -> Option<Fail> {
    if res.status != 429 {
        return None;
    }
    let raw = header_value(res, "retry-after").unwrap_or_else(|| "60".to_string());
    let n = js::parse_int(&raw);
    Some(Fail::RateLimit { retry_after: if n.is_nan() { 60.0 } else { n }, method: method.to_string() })
}

/// `res.headers.get(name)`: every value of the header, joined with ", ".
fn header_value(res: &Answer, name: &str) -> Option<String> {
    let values = res.headers.get_all(name).iter().map(|v| String::from_utf8_lossy(v.as_bytes()).into_owned()).collect::<Vec<_>>();
    (!values.is_empty()).then(|| values.join(", "))
}

/// ts/slack.ts originOf: the URL's origin (WHATWG), or the text itself when
/// it is not a URL.
pub fn origin_of(url: &str) -> String {
    match reqwest::Url::parse(url) {
        Ok(u) => u.origin().ascii_serialization(),
        Err(_) => url.to_string(),
    }
}

/// ts/slack.ts fetchOrSay's error: `what` got no answer at all.
fn no_answer(what: &str, url: &str) -> Fail {
    Fail::Error(format!("Slack request failed on {what}: no answer from {}", origin_of(url)))
}

/// Fails when the proxy asked for cannot be used: going direct instead would
/// pass it over.
fn proxied(net: &Net, what: &str, url: &str) -> Result<(), Fail> {
    match crate::netenv::proxy_problem(&net.env, url) {
        Some(why) => Err(Fail::Error(format!("Slack request failed on {what}: {why}"))),
        None => Ok(()),
    }
}

/// ts/slack.ts jsonOrSay, where the JavaScript then reads `.ok` of the value:
/// the body as text (UTF-8, a BOM dropped), then JSON.
fn json_body(what: &str, res: Answer) -> Res {
    let status = res.status;
    let bytes = res.body.map_err(|_| Fail::Error(format!("Slack request failed on {what}: the answer (HTTP {status}) was cut off")))?;
    let text = String::from_utf8_lossy(&bytes);
    let text = text.strip_prefix('\u{FEFF}').unwrap_or(&text);
    let Some(body) = js::parse_json(text) else {
        return Err(Fail::Error(format!("Slack error on {what}: the answer (HTTP {status}) is not JSON")));
    };
    if body.is_null() {
        // `null.ok` is a TypeError in the JavaScript.
        return Err(Fail::Error(NULL_OK.into()));
    }
    Ok(body)
}

/// What bun throws at `body.ok` of a `null` answer (callOnce,
/// callSessionOnce and authScopes all name it `body`).
const NULL_OK: &str = "null is not an object (evaluating 'body.ok')";

/// A header value as bun's fetch puts it on the wire: each character up to
/// U+00FF as one byte; `None` where fetch throws (a character past U+00FF)
/// or the value is not one HTTP takes.
fn header(value: &str) -> Option<reqwest::header::HeaderValue> {
    let bytes = value.chars().map(|c| u8::try_from(u32::from(c)).ok()).collect::<Option<Vec<u8>>>()?;
    reqwest::header::HeaderValue::from_bytes(&bytes).ok()
}

/// Whether `JSON.parse(text)` succeeds: ECMA-404's grammar, any depth, any
/// `\uXXXX` (lone surrogates included) and any number, however large.
pub fn js_json_parses(text: &str) -> bool {
    let b = text.as_bytes();
    let mut i = 0;
    let ws = |i: &mut usize| {
        while *i < b.len() && matches!(b[*i], b' ' | b'\t' | b'\n' | b'\r') {
            *i += 1;
        }
    };
    let digits = |i: &mut usize| -> bool {
        let start = *i;
        while *i < b.len() && b[*i].is_ascii_digit() {
            *i += 1;
        }
        *i > start
    };
    // What each open array (`[`) or object (`{`) expects next is kept on a
    // stack, so depth costs no recursion.
    let mut stack: Vec<u8> = Vec::new();
    loop {
        // A value.
        ws(&mut i);
        match b.get(i) {
            Some(b'{') | Some(b'[') => {
                let open = b[i];
                i += 1;
                ws(&mut i);
                let close = if open == b'{' { b'}' } else { b']' };
                if b.get(i) == Some(&close) {
                    i += 1;
                } else {
                    stack.push(open);
                    if open == b'{' {
                        if !string(b, &mut i) {
                            return false;
                        }
                        ws(&mut i);
                        if b.get(i) != Some(&b':') {
                            return false;
                        }
                        i += 1;
                    }
                    continue;
                }
            }
            Some(b'"') => {
                if !string(b, &mut i) {
                    return false;
                }
            }
            Some(b't') if b[i..].starts_with(b"true") => i += 4,
            Some(b'f') if b[i..].starts_with(b"false") => i += 5,
            Some(b'n') if b[i..].starts_with(b"null") => i += 4,
            Some(b'-' | b'0'..=b'9') => {
                if b[i] == b'-' {
                    i += 1;
                }
                match b.get(i) {
                    Some(b'0') => i += 1,
                    Some(b'1'..=b'9') => {
                        digits(&mut i);
                    }
                    _ => return false,
                }
                if b.get(i) == Some(&b'.') {
                    i += 1;
                    if !digits(&mut i) {
                        return false;
                    }
                }
                if matches!(b.get(i), Some(b'e' | b'E')) {
                    i += 1;
                    if matches!(b.get(i), Some(b'+' | b'-')) {
                        i += 1;
                    }
                    if !digits(&mut i) {
                        return false;
                    }
                }
            }
            _ => return false,
        }
        // After a value: the end, or what its array or object goes on with.
        loop {
            ws(&mut i);
            let Some(&open) = stack.last() else { return i == b.len() };
            let close = if open == b'{' { b'}' } else { b']' };
            match b.get(i) {
                Some(&c) if c == close => {
                    i += 1;
                    stack.pop();
                }
                Some(b',') => {
                    i += 1;
                    if open == b'{' {
                        ws(&mut i);
                        if !string(b, &mut i) {
                            return false;
                        }
                        ws(&mut i);
                        if b.get(i) != Some(&b':') {
                            return false;
                        }
                        i += 1;
                    }
                    break;
                }
                _ => return false,
            }
        }
    }
}

/// A JSON string at `b[*i]` (its opening quote), moving past it.
fn string(b: &[u8], i: &mut usize) -> bool {
    if b.get(*i) != Some(&b'"') {
        return false;
    }
    *i += 1;
    while let Some(&c) = b.get(*i) {
        match c {
            b'"' => {
                *i += 1;
                return true;
            }
            b'\\' => {
                match b.get(*i + 1) {
                    Some(b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't') => *i += 2,
                    Some(b'u') if b.len() >= *i + 6 && b[*i + 2..*i + 6].iter().all(u8::is_ascii_hexdigit) => *i += 6,
                    _ => return false,
                }
            }
            0..=0x1f => return false,
            _ => *i += 1,
        }
    }
    false
}

/// `body.ok === true`.
fn ok(body: &Value) -> bool {
    js::get(Some(body), "ok") == Some(&Value::Bool(true))
}

/// `body.error`, and `${body.error ?? "unknown"}`.
fn slack_error(body: &Value) -> (Option<Value>, String) {
    let err = js::coalesce(js::get(Some(body), "error"), None).cloned();
    let text = match &err {
        None => "unknown".to_string(),
        e => js::to_string(e.as_ref()),
    };
    (err, text)
}

/// `res.statusText`: for an HTTP/1 answer the phrase of its status line
/// (each byte one character, as bun reads it), else the status's standard
/// phrase (bun's fetch speaks HTTP/1, where a server sends that), else "".
fn status_text(res: &Response) -> String {
    let phrase = match res.version() {
        reqwest::Version::HTTP_10 | reqwest::Version::HTTP_11 => res.extensions().get::<hyper::ext::ReasonPhrase>().map(|p| p.as_bytes().to_vec()),
        _ => None,
    };
    match phrase {
        Some(p) => p.iter().map(|&b| char::from(b)).collect(),
        None => res.status().canonical_reason().unwrap_or("").to_string(),
    }
}

// fetch's redirect rule, as reqwest's default policy follows it: the
// Authorization and Cookie headers dropped on the way to another origin, a
// 301/302/303 POST sent on as a GET. fetch gives up after 20, reqwest's
// default after 10 (`.redirect(Policy::limited(20))` on the client's
// builder makes it fetch's).

/// A bare fetchOrSay(`what`, url), with `body` whether the caller reads the
/// answer's body: no answer is that error; a body that cannot be read whole
/// is said as jsonOrSay says it ("was cut off").
fn raw(what: &str, url: &str, net: &Net, make: impl Fn() -> reqwest::blocking::RequestBuilder, body: bool) -> Result<Raw, Fail> {
    let res = match Answer::local(url) {
        Some(local) => local.map_err(|()| no_answer(what, url))?,
        None => {
            proxied(net, what, url)?;
            // Only the download (the one that reads the body) is a GET.
            net.exchange(make, body, body).map_err(|()| no_answer(what, url))?
        }
    };
    let status = res.status;
    let encoding = header_value(&res, "content-encoding");
    // `await res.arrayBuffer()`, not caught: a file's error is bun's; a body
    // cut off is said in jsonOrSay's words.
    let body = match (body, res.body) {
        (false, _) => Vec::new(),
        (true, Ok(b)) => b,
        (true, Err(Some(e))) => return Err(Fail::Error(e)),
        (true, Err(None)) => return Err(Fail::Error(format!("Slack request failed on {what}: the answer (HTTP {status}) was cut off"))),
    };
    Ok(Raw { status, reason: Some(res.reason), body, encoding })
}

/// `new URLSearchParams(params).toString()`.
pub fn query_string(params: &[(&str, &str)]) -> String {
    let enc = |s: &str| {
        let mut o = String::new();
        for b in s.bytes() {
            match b {
                b'*' | b'-' | b'.' | b'_' | b'0'..=b'9' | b'A'..=b'Z' | b'a'..=b'z' => o.push(b as char),
                b' ' => o.push('+'),
                _ => o.push_str(&format!("%{b:02X}")),
            }
        }
        o
    };
    params.iter().map(|(k, v)| format!("{}={}", enc(k), enc(v))).collect::<Vec<_>>().join("&")
}

/// How requests with some credentials go out: the API's base and the client
/// (proxy, certificates) of the environment they may use (project_env.rs).
struct Net {
    env: Env,
    client: reqwest::blocking::Client,
    /// Whether it had an answer yet: later requests may reuse a connection
    /// the server is about to close.
    answered: Cell<bool>,
}

impl Net {
    fn new(env: Env, idle: Duration) -> Result<Net, Fail> {
        // fetch's limit of 20 redirects; it follows them as fetch does (see
        // `raw`).
        let client = crate::netenv::client(&env, idle, 20).map_err(|e| Fail::Error(format!("slack: cannot start the HTTP client: {e}")))?;
        Ok(Net { env, client, answered: Cell::new(false) })
    }

    fn base(&self) -> String {
        base_of(&self.env)
    }

    /// Sends what `make` builds and reads the answer (its body when `read`).
    ///
    /// `again` is for a request that only reads: when the connection was
    /// dropped before an answer, one that was kept alive most likely, it is
    /// asked once more, as fetch does. One that changes something is never
    /// sent twice: the first may have arrived. Nor is any request whose
    /// connection stayed silent.
    fn exchange(&self, make: impl Fn() -> reqwest::blocking::RequestBuilder, read: bool, again: bool) -> Result<Answer, ()> {
        let mut again = again && self.answered.get();
        loop {
            match transact(make(), read) {
                Ok(a) => {
                    self.answered.set(true);
                    return Ok(a);
                }
                Err(dropped) => {
                    if !(again && dropped) {
                        return Err(());
                    }
                    again = false;
                }
            }
        }
    }
}

/// One request and its answer; `Err(true)` when the connection was made and
/// then dropped without one. A command that catches signals itself
/// (realtime.rs) does not wait on it once it was asked to stop.
fn transact(req: reqwest::blocking::RequestBuilder, read: bool) -> Result<Answer, bool> {
    let go = move || {
        let _timers = crate::netenv::timers();
        req.send().map(|r| Answer::from_response(r, read)).map_err(|e| !e.is_connect() && !e.is_timeout() && !e.is_builder())
    };
    if !crate::realtime::interruptible() {
        return go();
    }
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(go());
    });
    loop {
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(r) => return r,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) if !crate::realtime::stopping() => {}
            Err(_) => return Err(false),
        }
    }
}

fn base_of(env: &Env) -> String {
    let b = env.get("SLACK_API_BASE").unwrap_or("https://slack.com/api");
    b.strip_suffix('/').unwrap_or(b).to_string()
}

pub struct Api<'a> {
    cfg: &'a Config,
    /// One for each set of credentials' environment, made when first used.
    nets: RefCell<Vec<Rc<Net>>>,
    /// The one the last request went through: an upload's or a download's
    /// URL comes from its answer.
    last: RefCell<Option<Rc<Net>>>,
    /// How long a silent connection is waited on.
    idle: Duration,
    /// SLACK_RATELIMIT_WAIT_SEC, read when ts/slack.ts is imported: before the
    /// dotenv files are loaded, so only the process's own environment counts.
    wait_budget: f64,
}

/// ts/slack.ts READ_CACHE_METHODS: the lookups one command repeats (the
/// gate, the guards, the preview), which ts/cli.ts main() turns the read
/// cache on for (enableReadCache).
const READ_CACHE_METHODS: &[&str] = &["auth.test", "conversations.info", "users.info"];
/// READ_CACHE_MS: an answer is reused for a minute, so a long-running
/// watcher still sees renames and joins.
const READ_CACHE: Duration = Duration::from_secs(60);

thread_local! {
    /// ts/slack.ts readCache: one per process, as the module's own map,
    /// whichever client asks. An answer is kept with the moment its request
    /// went out; a failed one is not kept.
    static READS: RefCell<HashMap<String, (Instant, Value)>> = RefCell::new(HashMap::new());
    /// An authScopes answer the TypeScript has not taken in yet (see
    /// `Api::auth_scopes_started`): it reaches the read cache once the next
    /// request is out, or the answer is waited for.
    static PENDING_SEED: RefCell<Option<(String, Value)>> = const { RefCell::new(None) };
}

/// The pending authScopes answer, into the read cache (see
/// `Api::auth_scopes_started`).
pub fn land_seed() {
    if let Some((key, body)) = PENDING_SEED.with(|p| p.borrow_mut().take()) {
        READS.with(|r| r.borrow_mut().insert(key, (Instant::now(), body)));
    }
}

/// ts/slack.ts timing: with SLACK_HUB_TIMING=1, one stderr line per Slack
/// call (method, status, ms), never the token, the arguments or the answer.
fn timing(method: &str, status: &str, started: Option<Instant>) {
    let ms = started.map_or(0.0, |t| t.elapsed().as_secs_f64() * 1000.0);
    out::timing(&format!("{method} {status} {}ms", ms.round()));
}

/// `method` without its `?query`.
fn bare(method: &str) -> &str {
    method.split_once('?').map_or(method, |(m, _)| m)
}

impl<'a> Api<'a> {
    pub fn new(cfg: &'a Config) -> Result<Api<'a>, Fail> {
        // bun's fetch sets no time limit but gives up on a silent connection
        // (netenv::IDLE). A base URL that is not http(s) (or no URL at all)
        // makes every request fail with fetchOrSay's text. Proxies and
        // certificates are read as bun's fetch reads them (netenv).
        let v = cfg.start_env.get("SLACK_RATELIMIT_WAIT_SEC").map_or(f64::NAN, js::string_to_number);
        let wait_budget = if v.is_finite() && v >= 0.0 { v } else { 120.0 };
        Ok(Api { cfg, nets: RefCell::new(Vec::new()), last: RefCell::new(None), idle: crate::netenv::IDLE, wait_budget })
    }

    /// `new`, or the command ends with its error: its message, exit 1 (an
    /// HTTP client that cannot start: a proxy or certificate setting it
    /// cannot read).
    pub fn open(cfg: &'a Config) -> Api<'a> {
        Api::new(cfg).unwrap_or_else(|e| crate::cli::fail(&e.message()))
    }

    /// ts/slack.ts setRateLimitWait: how long a call may wait out 429s from
    /// now on (`ask --pending` sets 0: a throttled pass says so instead;
    /// `stream` sets 0: it schedules around Retry-After itself).
    pub fn set_rate_limit_wait(&mut self, sec: f64) {
        self.wait_budget = sec;
    }

    /// The configuration the client was made with.
    pub fn cfg(&self) -> &Config {
        self.cfg
    }

    /// The way out for a request that carries `credentials`.
    fn net(&self, credentials: &[&str]) -> Result<Rc<Net>, Fail> {
        let env = self.cfg.api_env(credentials);
        let known = self.nets.borrow().iter().find(|n| n.env.equals(&env)).cloned();
        let net = match known {
            Some(n) => n,
            None => {
                let n = Rc::new(Net::new(env, self.idle)?);
                self.nets.borrow_mut().push(n.clone());
                n
            }
        };
        *self.last.borrow_mut() = Some(net.clone());
        Ok(net)
    }

    /// The way out of the request that named this URL.
    fn last_net(&self) -> Result<Rc<Net>, Fail> {
        let last = self.last.borrow().clone();
        last.map_or_else(|| self.net(&[]), Ok)
    }

    /// The request as `fetch` sends it from callOnce, callSessionOnce and
    /// authScopes: the Authorization header, and the Cookie header when
    /// `cookie` is not empty. `what` names the request in fetchOrSay's error.
    fn send(&self, token: &str, method: &str, what: &str, how: &How, cookie: Option<&str>) -> Result<Answer, Fail> {
        // A read-only workspace: only readonly::READ_METHODS go out.
        crate::readonly::guard_method(method);
        let cookie = cookie.filter(|c| !c.is_empty());
        let net = self.net(&[token, cookie.unwrap_or_default()])?;
        let url = format!("{}/{method}", net.base());
        if let Some(local) = Answer::local(&url) {
            return local.map_err(|()| no_answer(what, &url));
        }
        proxied(&net, what, &url)?;
        let authorization = header(&format!("Bearer {token}")).ok_or_else(|| no_answer(what, &url))?;
        let cookie = cookie.map(|c| header(&format!("d={c}")).ok_or_else(|| no_answer(what, &url))).transpose()?;
        let mut left = None;
        if let How::Post { deadline: Some(d), .. } = how {
            // The signal fired already (a rate-limit wait used it up): fetch rejects at once.
            left = Some(d.checked_duration_since(std::time::Instant::now()).filter(|left| !left.is_zero()).ok_or_else(|| no_answer(what, &url))?);
        }
        let make = || {
            let mut req = match how {
                How::Get => net.client.get(&url),
                How::Post { content_type, body, .. } => net.client.post(&url).header("Content-Type", *content_type).body(body.clone()),
            };
            if let Some(left) = left {
                req = req.timeout(left);
            }
            req = req.header("Authorization", authorization.clone());
            if let Some(c) = &cookie {
                req = req.header("Cookie", c.clone());
            }
            req
        };
        net.exchange(make, true, matches!(how, How::Get)).map_err(|()| no_answer(what, &url))
    }

    /// `cookie ?? resolveCookie()` for a desktop token, and no cookie for any
    /// other: what callOnce, authScopes and a download send.
    pub fn public_cookie(&self, token: &str, cookie: Option<&str>) -> Option<String> {
        if token.starts_with("xoxc-") {
            cookie.map(str::to_string).or_else(|| self.cfg.default_cookie())
        } else {
            None
        }
    }

    /// ts/slack.ts callOnce; `method` carries `?query` for a GET.
    fn call_once(&self, token: &str, method: &str, how: &How, cookie: Option<&str>) -> Res {
        let cookie = self.public_cookie(token, cookie);
        let started = Instant::now();
        let res = self.send(token, method, method, how, cookie.as_deref());
        land_seed();
        let res = res?;
        timing(bare(method), &res.status.to_string(), Some(started));
        if let Some(e) = rate_limited(&res, method) {
            return Err(e);
        }
        let body = json_body(method, res)?;
        if ok(&body) {
            return Ok(body);
        }
        let (err, err_s) = slack_error(&body);
        let is = |s: &str| err.as_ref() == Some(&Value::String(s.to_string()));
        if is("ratelimited") {
            return Err(Fail::RateLimit { retry_after: 60.0, method: method.to_string() });
        }
        if is("invalid_auth") && token.starts_with("xoxc-") && cookie.as_deref().is_none_or(str::is_empty) {
            return Err(Fail::Error(
                "Desktop app token (xoxc-) needs its session cookie to be accepted by the public Slack API.\nAttach it:  slack auth firefox   (Linux/macOS/Windows)   or   slack auth chrome   (macOS/Linux)\nOr replace the token with an xoxp- user token:\n  slack auth login".into(),
            ));
        }
        if (is("missing_scope") || is("cannot_dm_bot")) && token.starts_with("xoxb-") {
            if method.starts_with("agents.sessions.") {
                return Err(Fail::Error(format!("Slack error on {method}: {err_s}. Agent sessions need a granular bot token with chat:write and app membership in the channel.")));
            }
            let why = if is("cannot_dm_bot") {
                "you're authenticated as a bot, so \"@you\" is the bot itself and it can't DM itself"
            } else {
                "this bot token lacks the user scope this action needs"
            };
            return Err(Fail::Error(format!(
                "Slack error on {method}: {err_s} — {why}.\nTailing/DMing people and listing users need a user session, not a bot token.\n  Switch workspace:  slack auth ls   then   slack auth use <name>\n  Or import your Slack desktop session:  slack auth login"
            )));
        }
        Err(Fail::Error(format!("Slack error on {method}: {err_s}{}", self.cfg.auth_source_hint(&err_s, token))))
    }

    /// ts/slack.ts callSessionOnce: the internal API, which takes any token
    /// and the cookie only as given.
    #[allow(dead_code)] // shared infrastructure: no native command uses it yet (P5 onwards will)
    fn call_session_once(&self, token: &str, method: &str, how: &How, cookie: Option<&str>) -> Res {
        let started = Instant::now();
        let res = self.send(token, method, method, how, cookie);
        land_seed();
        let res = res?;
        timing(bare(method), &res.status.to_string(), Some(started));
        if let Some(e) = rate_limited(&res, method) {
            return Err(e);
        }
        let body = json_body(method, res)?;
        if ok(&body) {
            return Ok(body);
        }
        let (err, err_s) = slack_error(&body);
        let is = |s: &str| err.as_ref() == Some(&Value::String(s.to_string()));
        if is("ratelimited") {
            return Err(Fail::RateLimit { retry_after: 60.0, method: method.to_string() });
        }
        if (is("invalid_auth") || is("not_authed")) && !token.starts_with("xoxc-") {
            return Err(Fail::Error(format!("{method} requires a desktop app session token (xoxc-).\nImport from Slack desktop:  slack auth login")));
        }
        if (is("invalid_auth") || is("not_authed")) && cookie.is_none_or(str::is_empty) {
            return Err(Fail::Error(format!(
                "{method} also requires the xoxd session cookie.\nAttach it with:  slack auth firefox   (Linux/macOS/Windows)   or   slack auth chrome   (macOS/Linux)"
            )));
        }
        Err(Fail::Error(format!("Slack error on {method}: {err_s}{}", self.cfg.auth_source_hint(&err_s, token))))
    }

    /// ts/slack.ts withRateLimitWait: while `once` is rate limited and the
    /// budget allows, one stderr line, the wait, and again. The test is the
    /// TypeScript's `!(waited + retryAfter > budget)`, so a NaN keeps waiting.
    #[allow(clippy::neg_cmp_op_on_partial_ord)]
    fn wait(&self, mut once: impl FnMut() -> Res) -> Res {
        let mut waited = 0.0;
        loop {
            match once() {
                Err(Fail::RateLimit { retry_after, method: m }) if !(waited + retry_after > self.wait_budget) => {
                    waited += retry_after;
                    let e = Fail::RateLimit { retry_after, method: m };
                    out::err(&format!("slack: {} — waiting", e.message()));
                    sleep_ms(retry_after * 1000.0);
                }
                r => return r,
            }
        }
    }

    /// ts/slack.ts readCacheKey: the base URL, the token, the cookie a
    /// desktop token goes out with, the method and the query.
    fn read_key(&self, token: &str, method: &str, query: &str, cookie: Option<&str>) -> String {
        let cookie = self.public_cookie(token, cookie);
        let base = base_of(&self.cfg.api_env(&[token, cookie.as_deref().unwrap_or_default()]));
        js::stringify(&serde_json::json!([base, token, cookie, method, query]))
    }

    /// ts/slack.ts `get`: the params as a query string; auth.test,
    /// conversations.info and users.info answered from the read cache when
    /// this process asked the same within the minute (cachedGet).
    pub fn get(&self, token: &str, method: &str, params: &[(&str, &str)], cookie: Option<&str>) -> Res {
        let query = query_string(params);
        let cached = READ_CACHE_METHODS.contains(&method);
        let key = if cached { self.read_key(token, method, &query, cookie) } else { String::new() };
        if cached {
            let hit = READS.with(|r| r.borrow().get(&key).filter(|(at, _)| at.elapsed() < READ_CACHE).map(|(_, v)| v.clone()));
            if let Some(v) = hit {
                timing(method, "cached", None);
                return Ok(v);
            }
        }
        let at = Instant::now();
        let full = format!("{method}?{query}");
        let value = self.wait(|| self.call_once(token, &full, &How::Get, cookie))?;
        if cached {
            READS.with(|r| r.borrow_mut().insert(key, (at, value.clone())));
        }
        Ok(value)
    }

    /// ts/slack.ts `post`: `JSON.stringify(body)` as an application/json
    /// body. A write may change what the lookups answer: the read cache is
    /// emptied first.
    pub fn post(&self, token: &str, method: &str, body: &Value, cookie: Option<&str>) -> Res {
        READS.with(|r| r.borrow_mut().clear());
        let how = How::Post { content_type: "application/json", body: js::stringify(body), deadline: None };
        self.wait(|| self.call_once(token, method, &how, cookie))
    }

    /// ts/slack.ts reactionAdd: reactions.add, and for a bot that is not in
    /// a public channel (chat:write.public posts there without membership,
    /// but cannot react), conversations.join and the reaction once more.
    pub fn reaction_add(&self, token: &str, channel: &str, ts: &Value, name: &str, cookie: Option<&str>) -> Res {
        let params = serde_json::json!({ "channel": channel, "timestamp": ts, "name": name });
        match self.post(token, "reactions.add", &params, cookie) {
            Err(Fail::Error(m)) if token.starts_with("xoxb-") && channel.starts_with('C') && m == "Slack error on reactions.add: not_in_channel" => {
                match self.post(token, "conversations.join", &serde_json::json!({ "channel": channel }), cookie) {
                    Ok(_) => {}
                    Err(e) => {
                        return Err(Fail::Error(format!(
                            "Could not join channel to add reaction: {}\n  Invite the bot to the channel, or grant channels:join for public channels.",
                            e.message()
                        )))
                    }
                }
                self.post(token, "reactions.add", &params, cookie)
            }
            r => r,
        }
    }

    /// `post` with `signal: AbortSignal.timeout(ms)` (ts/slack.ts agentPost,
    /// which leaves the read cache as it is): one deadline for every try,
    /// rate-limit waits included; past it the request is fetchOrSay's "no
    /// answer" (an answer cut off by it, "cut off").
    pub fn post_within(&self, token: &str, method: &str, body: &Value, ms: u64) -> Res {
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(ms);
        let how = How::Post { content_type: "application/json", body: js::stringify(body), deadline: Some(deadline) };
        self.wait(|| self.call_once(token, method, &how, None))
    }

    /// ts/slack.ts postSession: `new URLSearchParams({ token, ...params })` as
    /// a form body (a `token` among the params keeps the first place, with
    /// its own value), the cookie only as given.
    #[allow(dead_code)] // shared infrastructure: no native command uses it yet (P5 onwards will)
    pub fn post_session(&self, token: &str, method: &str, params: &[(&str, &str)], cookie: Option<&str>) -> Res {
        let mut fields: Vec<(&str, &str)> = vec![("token", token)];
        for &(k, v) in params {
            match fields.iter_mut().find(|(fk, _)| *fk == k) {
                Some(f) => f.1 = v,
                None => fields.push((k, v)),
            }
        }
        let how = How::Post { content_type: "application/x-www-form-urlencoded", body: query_string(&fields), deadline: None };
        self.wait(|| self.call_session_once(token, method, &how, cookie))
    }

    /// ts/slack.ts authScopes: auth.test fetched directly, outside
    /// withRateLimitWait (a 429 is thrown at once), with the scopes from its
    /// `x-oauth-scopes` header.
    pub fn auth_scopes(&self, token: &str, cookie: Option<&str>) -> Result<AuthScopes, Fail> {
        let r = self.auth_scopes_started(token, cookie);
        land_seed();
        r
    }

    /// authScopes started and not waited for yet (cmdSend's `selfPending`,
    /// which other requests go out beside): its answer reaches the read
    /// cache as bun would take it in, once the next request is out (after
    /// a write's emptying of the cache) or when `land_seed` says it is
    /// waited for.
    pub fn auth_scopes_started(&self, token: &str, cookie: Option<&str>) -> Result<AuthScopes, Fail> {
        let cookie = self.public_cookie(token, cookie);
        let started = Instant::now();
        let res = self.send(token, "auth.test", "auth.test", &How::Get, cookie.as_deref());
        land_seed();
        let res = res?;
        timing("auth.test", &res.status.to_string(), Some(started));
        if let Some(e) = rate_limited(&res, "auth.test") {
            return Err(e);
        }
        let header = header_value(&res, "x-oauth-scopes").unwrap_or_default();
        let body = json_body("auth.test", res)?;
        if !ok(&body) {
            return Err(Fail::Error(format!("Slack error on auth.test: {}", slack_error(&body).1)));
        }
        // A later authTest() for the same token is answered from this one.
        let key = self.read_key(token, "auth.test", "", cookie.as_deref());
        PENDING_SEED.with(|p| *p.borrow_mut() = Some((key, body.clone())));
        let field = |k: &str| js::coalesce(js::get(Some(&body), k), None).cloned().unwrap_or_else(|| Value::String(String::new()));
        Ok(AuthScopes {
            user_id: field("user_id"),
            user: field("user"),
            bot_id: field("bot_id"),
            team: field("team"),
            url: field("url"),
            scopes: header.split(',').map(js::trim).filter(|s| !s.is_empty()).map(str::to_string).collect(),
        })
    }

    /// `fetchOrSay(what, url, { headers })` (a download, `what` "the
    /// download"): no rate-limit wait, no JSON; the body read whole. A header
    /// value fetch would refuse is its "no answer", as in `send`.
    pub fn raw_get(&self, what: &str, url: &str, headers: &[(&str, &str)]) -> Result<Raw, Fail> {
        let net = self.last_net()?;
        let headers = headers.iter().map(|&(k, v)| Ok((k, header(v).ok_or_else(|| no_answer(what, url))?))).collect::<Result<Vec<_>, Fail>>()?;
        let make = || headers.iter().fold(net.client.get(url), |req, (k, v)| req.header(*k, v.clone()));
        raw(what, url, &net, make, true)
    }

    /// `fetchOrSay(what, url, { method: "POST", headers: { "Content-Type": … },
    /// body })` (the upload slot, `what` "the upload"): no Authorization, no
    /// rate-limit wait, no JSON, and the answer's body left unread.
    pub fn raw_post(&self, what: &str, url: &str, content_type: &str, body: Vec<u8>) -> Result<Raw, Fail> {
        crate::readonly::guard_write(what);
        // The idle time runs while the body goes out, so a large one gets the
        // time a slow line (10 kB/s) needs for it.
        let idle = self.idle + Duration::from_secs(body.len() as u64 / 10_000);
        let net = Net::new(self.last_net()?.env.clone(), idle)?;
        raw(what, url, &net, || net.client.post(url).header("Content-Type", content_type).body(body.clone()), false)
    }

    /// ts/todo.ts withRateLimitRetry: back off and retry a 429 three times.
    pub fn retry<T>(&self, label: &str, mut f: impl FnMut() -> Result<T, Fail>) -> Result<T, Fail> {
        let mut attempt = 0;
        loop {
            match f() {
                Err(Fail::RateLimit { retry_after, .. }) => {
                    if attempt >= 3 {
                        return Err(Fail::Error(format!("Slack rate limit hit on {label} — gave up after 3 retries. Try again in a minute.")));
                    }
                    out::err(&format!("Warning: Slack rate limit hit on {label} — backing off for {}s", js::num_to_string(retry_after)));
                    if !self.cfg.test_env() {
                        sleep_ms(retry_after * 1000.0);
                    }
                }
                r => return r,
            }
            attempt += 1;
        }
    }
}

/// `setTimeout(r, ms)`: a delay under 1 ms, past 2^31-1 ms or not a number
/// is 1 ms.
fn sleep_ms(ms: f64) {
    let ms = if (1.0..=2_147_483_647.0).contains(&ms) { ms as u64 } else { 1 };
    std::thread::sleep(std::time::Duration::from_millis(ms));
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    #[test]
    fn query_string_is_urlsearchparams() {
        assert_eq!(query_string(&[("query", "a b&c~ü/=+*'()!%"), ("page", "1")]), "query=a+b%26c%7E%C3%BC%2F%3D%2B*%27%28%29%21%25&page=1");
        assert_eq!(query_string(&[]), "");
    }

    /// One request as the server saw it: the request line, the headers
    /// (lower-cased names) and the body.
    struct Seen {
        line: String,
        headers: Vec<(String, String)>,
        body: Vec<u8>,
    }

    impl Seen {
        fn header(&self, name: &str) -> Option<&str> {
            self.headers.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
        }
    }

    type Answer = fn(&Seen) -> (u16, Vec<(&'static str, &'static str)>, &'static str);

    /// A small HTTP/1.1 server on a free port, answering each request with
    /// `answer`; what it was sent is kept.
    fn server(answer: Answer) -> (String, Arc<Mutex<Vec<Seen>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&seen);
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let log = Arc::clone(&log);
                std::thread::spawn(move || {
                    let mut out = stream.try_clone().unwrap();
                    let mut reader = BufReader::new(stream);
                    loop {
                        let mut line = String::new();
                        if reader.read_line(&mut line).unwrap_or(0) == 0 {
                            return;
                        }
                        let mut headers = Vec::new();
                        loop {
                            let mut h = String::new();
                            reader.read_line(&mut h).unwrap();
                            let h = h.trim_end();
                            if h.is_empty() {
                                break;
                            }
                            let (k, v) = h.split_once(':').unwrap();
                            headers.push((k.to_ascii_lowercase(), v.trim().to_string()));
                        }
                        let len = headers.iter().find(|(k, _)| k == "content-length").map_or(0, |(_, v)| v.parse().unwrap());
                        let mut body = vec![0; len];
                        reader.read_exact(&mut body).unwrap();
                        let req = Seen { line: line.trim_end().to_string(), headers, body };
                        let (status, extra, text) = answer(&req);
                        log.lock().unwrap().push(req);
                        let mut resp = format!("HTTP/1.1 {status} Whatever\r\ncontent-length: {}\r\n", text.len());
                        for (k, v) in extra {
                            resp.push_str(&format!("{k}: {v}\r\n"));
                        }
                        resp.push_str("\r\n");
                        resp.push_str(text);
                        out.write_all(resp.as_bytes()).unwrap();
                    }
                });
            }
        });
        (base, seen)
    }

    fn config(base: &str) -> Config {
        Config::for_tests(&[("SLACK_API_BASE", &format!("{base}/api/")), ("SLACK_RATELIMIT_WAIT_SEC", "100")])
    }

    fn message<T>(r: Result<T, Fail>) -> String {
        match r {
            Err(e) => e.message(),
            Ok(_) => "ok".into(),
        }
    }

    #[test]
    fn repeated_reads_share_results_but_failures_and_writes_start_fresh() {
        let (base, seen) = server(|r| {
            let body = if r.line.contains("user=missing") { r#"{"ok":false,"error":"user_not_found"}"# } else { r#"{"ok":true,"user":{"id":"U00000001"}}"# };
            (200, vec![], body)
        });
        let cfg = config(&base);
        let api = Api::new(&cfg).ok().unwrap();
        for _ in 0..2 { api.get("xoxc-fake", "users.info", &[("user", "U00000001")], Some("xoxd-a")).ok().unwrap(); }
        assert_eq!(seen.lock().unwrap().len(), 1);
        api.get("xoxc-fake", "users.info", &[("user", "U00000001")], Some("xoxd-b")).ok().unwrap();
        assert_eq!(seen.lock().unwrap().len(), 2);
        for _ in 0..2 { assert!(api.get("xoxc-fake", "users.info", &[("user", "missing")], Some("xoxd-a")).is_err()); }
        assert_eq!(seen.lock().unwrap().len(), 4);
        api.post("xoxc-fake", "reactions.add", &serde_json::json!({}), Some("xoxd-a")).ok().unwrap();
        api.get("xoxc-fake", "users.info", &[("user", "U00000001")], Some("xoxd-a")).ok().unwrap();
        assert_eq!(seen.lock().unwrap().len(), 6);
    }

    // What bun sends and answers for the same calls was recorded from
    // ts/slack.ts (conversationInfoSession, inviteToChannel, authScopes, and
    // uploadFile's fetch) against tests/mock.ts.
    #[test]
    fn session_calls_are_form_posts_with_their_own_errors() {
        let (base, seen) = server(|r| {
            let auth = r.header("authorization").unwrap_or("");
            let body = match auth {
                "Bearer xoxp-t" => r#"{"ok":false,"error":"invalid_auth"}"#,
                "Bearer xoxc-nocookie" => r#"{"ok":false,"error":"not_authed"}"#,
                "Bearer xoxb-x" => r#"{"ok":false,"error":"channel_not_found"}"#,
                _ => r#"{"ok":true,"channel":{"id":"C1"}}"#,
            };
            (200, vec![], body)
        });
        let cfg = config(&base);
        let api = Api::new(&cfg).ok().unwrap();
        let ok = api.post_session("xoxc-t", "conversations.info", &[("channel", "C1")], Some("xoxd-c")).ok().unwrap();
        assert_eq!(ok["channel"]["id"], "C1");
        assert_eq!(message(api.post_session("xoxp-t", "conversations.info", &[("channel", "C1")], None)), "conversations.info requires a desktop app session token (xoxc-).\nImport from Slack desktop:  slack auth login");
        assert_eq!(message(api.post_session("xoxc-nocookie", "conversations.info", &[("channel", "C1")], None)), "conversations.info also requires the xoxd session cookie.\nAttach it with:  slack auth firefox   (Linux/macOS/Windows)   or   slack auth chrome   (macOS/Linux)");
        assert_eq!(message(api.post_session("xoxb-x", "conversations.info", &[("channel", "C 1&=")], None)), "Slack error on conversations.info: channel_not_found");
        api.post_session("xoxc-t", "x.y", &[("a", "1"), ("token", "other")], None).ok().unwrap();
        let seen = seen.lock().unwrap();
        assert_eq!(seen[0].line, "POST /api/conversations.info HTTP/1.1");
        assert_eq!(seen[0].header("content-type"), Some("application/x-www-form-urlencoded"));
        assert_eq!(seen[0].header("cookie"), Some("d=xoxd-c"));
        assert_eq!(seen[0].header("authorization"), Some("Bearer xoxc-t"));
        assert_eq!(seen[0].body, b"token=xoxc-t&channel=C1");
        // No cookie of the environment's for a session call without one.
        assert_eq!(seen[2].header("cookie"), None);
        assert_eq!(seen[3].body, b"token=xoxb-x&channel=C+1%26%3D");
        assert_eq!(seen[4].body, b"token=other&a=1");
    }

    #[test]
    fn json_parse_acceptance_is_ecma_404() {
        for ok in [
            "null", " 1 ", "-0.5e+10", "\"\\ud800\"", "1e400", "[]", "{}", "[1,[2,{\"a\":[]}],\"x\"]", "{\"a\":1,\"a\":2}", "\"\u{2028}\\/\"", "\t\r\n[]",
            &format!("{}{}", "[".repeat(5000), "]".repeat(5000)),
        ] {
            assert!(js_json_parses(ok), "{ok:?}");
        }
        for bad in ["", "<html>", "[1,]", "{\"a\"}", "{a:1}", "01", "1.", ".5", "+1", "\"\\x\"", "\"\\u12\"", "\"\t\"", "[1] 2", "nul", "\u{feff}[]", "{\"a\":1,}", "[", "\"", "-", "1e"] {
            assert!(!js_json_parses(bad), "{bad:?}");
        }
    }

    #[test]
    fn headers_as_bun_sends_them() {
        assert_eq!(header("Bearer xoxp-ü·ÿ").unwrap().as_bytes(), b"Bearer xoxp-\xfc\xb7\xff");
        assert_eq!(header("Bearer a\tb").unwrap().as_bytes(), b"Bearer a\tb");
        assert!(header("Bearer 日本").is_none());
        assert!(header("Bearer 😀").is_none());
    }

    #[test]
    fn a_null_answer_is_buns_type_error() {
        let (base, _) = server(|_| (200, vec![], "null"));
        let cfg = config(&base);
        let api = Api::new(&cfg).ok().unwrap();
        assert_eq!(message(api.get("xoxp-t", "auth.test", &[], None)), "null is not an object (evaluating 'body.ok')");
        // fetch refuses a header past latin1 before sending: no request.
        assert_eq!(message(api.get("xoxp-日", "auth.test", &[], None)), format!("Slack request failed on auth.test?: no answer from {base}"));
    }

    #[test]
    fn origins_as_whatwg_writes_them() {
        assert_eq!(origin_of("http://127.0.0.1:1/api/auth.test?"), "http://127.0.0.1:1");
        assert_eq!(origin_of("HTTP://Example.COM:80/x"), "http://example.com");
        assert_eq!(origin_of("https://ex.com:443/a"), "https://ex.com");
        assert_eq!(origin_of("http://[::1]:1/a"), "http://[::1]:1");
        assert_eq!(origin_of("http://ünï.example:8080/a"), "http://xn--n-nga1b.example:8080");
        assert_eq!(origin_of("http://0x7f.1:1/a"), "http://127.0.0.1:1");
        assert_eq!(origin_of("file:///nonexistent/a"), "null");
        assert_eq!(origin_of("/auth.test?"), "/auth.test?");
    }

    #[test]
    fn failures_in_the_typescripts_words() {
        let (base, _) = server(|r| match r.line.as_str() {
            l if l.contains("/html") => (502, vec![], "<html>bad gateway</html>"),
            l if l.contains("/surrogate") => (200, vec![], r#"{"ok":true,"x":"\ud800"}"#),
            l if l.contains("/null") => (200, vec![], "null"),
            _ => (200, vec![], r#"{"ok":true}"#),
        });
        let cfg = config(&base);
        let api = Api::new(&cfg).ok().unwrap();
        assert_eq!(message(api.get("xoxp-t", "html", &[("a", "1")], None)), "Slack error on html?a=1: the answer (HTTP 502) is not JSON");
        assert_eq!(message(api.post("xoxp-t", "html", &json!({}), None)), "Slack error on html: the answer (HTTP 502) is not JSON");
        assert_eq!(message(api.post_session("xoxc-t", "html", &[], Some("c"))), "Slack error on html: the answer (HTTP 502) is not JSON");
        assert_eq!(api.get("xoxp-t", "surrogate", &[], None).ok(), Some(json!({ "ok": true, "x": "\u{fffd}" })));
        assert_eq!(message(api.get("xoxp-t", "null", &[], None)), "null is not an object (evaluating 'body.ok')");
        let nowhere = Config::for_tests(&[("SLACK_API_BASE", "http://127.0.0.1:1/api")]);
        let api = Api::new(&nowhere).ok().unwrap();
        assert_eq!(message(api.get("xoxp-t", "users.list", &[("limit", "200")], None)), "Slack request failed on users.list?limit=200: no answer from http://127.0.0.1:1");
        assert_eq!(message(api.auth_scopes("xoxp-t", None)), "Slack request failed on auth.test: no answer from http://127.0.0.1:1");
        assert_eq!(message(api.raw_post("the upload", "http://127.0.0.1:1/up", "application/octet-stream", vec![])), "Slack request failed on the upload: no answer from http://127.0.0.1:1");
        let relative = Config::for_tests(&[("SLACK_API_BASE", "")]);
        let api = Api::new(&relative).ok().unwrap();
        assert_eq!(message(api.get("xoxp-t", "auth.test", &[], None)), "Slack request failed on auth.test?: no answer from /auth.test?");
        let file = Config::for_tests(&[("SLACK_API_BASE", "file:///nonexistent/api")]);
        let api = Api::new(&file).ok().unwrap();
        // bun's fetch answers a file: URL itself: 200, and a body it cannot read.
        assert_eq!(message(api.get("xoxp-t", "auth.test", &[], None)), "Slack request failed on auth.test?: the answer (HTTP 200) was cut off");
        let data = Config::for_tests(&[("SLACK_API_BASE", "data:application/json,{\"ok\":true,\"x\":1}#")]);
        let api = Api::new(&data).ok().unwrap();
        assert_eq!(api.get("xoxp-t", "auth.test", &[], None).ok(), Some(json!({ "ok": true, "x": 1 })));
    }

    #[test]
    fn post_sends_json_stringify() {
        let (base, seen) = server(|_| (200, vec![], r#"{"ok":true}"#));
        let cfg = config(&base);
        let api = Api::new(&cfg).ok().unwrap();
        api.post("xoxp-t", "conversations.invite", &json!({ "channel": "C1", "users": "U1,U2", "n": 1.0, "2": -0.0 }), None).ok().unwrap();
        let seen = seen.lock().unwrap();
        assert_eq!(seen[0].line, "POST /api/conversations.invite HTTP/1.1");
        assert_eq!(seen[0].header("content-type"), Some("application/json"));
        assert_eq!(String::from_utf8_lossy(&seen[0].body), r#"{"2":0,"channel":"C1","users":"U1,U2","n":1}"#);
    }

    #[test]
    fn auth_scopes_reads_the_header_and_never_waits() {
        let (base, seen) = server(|r| match r.header("authorization").unwrap_or("") {
            "Bearer xoxp-t" => (200, vec![("x-oauth-scopes", " chat:write, users:read,, ")], r#"{"ok":true,"user_id":"U1","user":"me","team":"Acme","url":5}"#),
            "Bearer xoxp-429" => (429, vec![("retry-after", "7")], r#"{"ok":false}"#),
            _ => (200, vec![], r#"{"ok":false}"#),
        });
        let cfg = config(&base);
        let api = Api::new(&cfg).ok().unwrap();
        let a = api.auth_scopes("xoxp-t", None).ok().unwrap();
        assert_eq!((a.user_id, a.user, a.bot_id, a.team, a.url), (json!("U1"), json!("me"), json!(""), json!("Acme"), json!(5)));
        assert_eq!(a.scopes, ["chat:write", "users:read"]);
        assert_eq!(message(api.auth_scopes("xoxp-429", None)), "Slack rate limited on auth.test — retry after 7s");
        assert_eq!(message(api.auth_scopes("xoxp-other", None)), "Slack error on auth.test: unknown");
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 3);
        assert_eq!(seen[0].line, "GET /api/auth.test HTTP/1.1");
        assert_eq!(seen[0].header("content-type"), None);
    }

    /// The child half of `a_readonly_workspace_sends_only_reads`: armed for
    /// a read-only workspace, a read goes out, then the request named in
    /// `SLACK_HUB_TEST_READONLY` must end the process before it is sent.
    /// Without that variable (any ordinary `cargo test`) it does nothing.
    #[test]
    fn readonly_child() {
        let Ok(spec) = std::env::var("SLACK_HUB_TEST_READONLY") else { return };
        let (base, how, method) = {
            let mut parts = spec.splitn(3, ' ');
            (parts.next().unwrap().to_string(), parts.next().unwrap().to_string(), parts.next().unwrap().to_string())
        };
        let cfg = config(&base);
        let api = Api::new(&cfg).ok().unwrap();
        crate::readonly::arm("acme");
        api.get("xoxp-t", "users.info", &[("user", "U00000001")], None).ok().unwrap();
        let _ = match how.as_str() {
            "get" => api.get("xoxp-t", &method, &[], None).map(|_| ()),
            "post" => api.post("xoxp-t", &method, &json!({ "channel": "C00000001" }), None).map(|_| ()),
            _ => api.raw_post(&method, &format!("{base}/api/upload-slot"), "application/octet-stream", vec![1]).map(|_| ()),
        };
        panic!("{how} {method} was not refused");
    }

    /// readonly.rs at the HTTP layer, in a process of its own (a refusal
    /// exits): on a read-only workspace only READ_METHODS go out. A method
    /// nobody classified (one Slack may add later) is refused like a known
    /// write, whichever way it is sent, and nothing reaches the server.
    #[test]
    fn a_readonly_workspace_sends_only_reads() {
        for (how, method, named) in [
            ("post", "brandNew.thing.write", "brandNew.thing.write"),
            ("get", "brandNew.thing.read?x=1", "brandNew.thing.read"),
            ("post", "chat.postMessage", "chat.postMessage"),
            ("post", "chat.update", "chat.update"),
            ("post", "reactions.add", "reactions.add"),
            ("post", "files.completeUploadExternal", "files.completeUploadExternal"),
            ("post", "slackLists.items.create", "slackLists.items.create"),
            ("post", "agents.sessions.setStatus", "agents.sessions.setStatus"),
            ("raw", "the upload", "the upload"),
        ] {
            let (base, seen) = server(|_| (200, vec![], r#"{"ok":true}"#));
            let out = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "api::tests::readonly_child", "--nocapture", "--test-threads=1"])
                .env("SLACK_HUB_TEST_READONLY", format!("{base} {how} {method}"))
                .output()
                .unwrap();
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert_eq!(out.status.code(), Some(1), "{how} {method}: {stderr}");
            assert!(stderr.contains(&crate::readonly::message("acme", named)), "{how} {method}: {stderr}");
            let seen = seen.lock().unwrap();
            assert_eq!(seen.iter().map(|r| r.line.as_str()).collect::<Vec<_>>(), ["GET /api/users.info?user=U00000001 HTTP/1.1"], "{how} {method}");
        }
    }

    #[test]
    fn raw_requests_carry_only_what_they_are_given() {
        let (base, seen) = server(|_| (200, vec![], "uploaded"));
        let cfg = config(&base);
        let api = Api::new(&cfg).ok().unwrap();
        let r = api.raw_post("the upload", &format!("{base}/api/upload-slot"), "application/octet-stream", vec![0, 1, 255]).ok().unwrap();
        // The reason phrase the server sent; the body unread, as uploadFile leaves it.
        assert_eq!((r.status, r.reason.as_deref(), r.body.as_slice(), r.ok(), r.encoding.as_deref()), (200, Some("Whatever"), &b""[..], true, None));
        let r = api.raw_get("the download", &format!("{base}/files/x"), &[("Authorization", "Bearer xoxp-t"), ("Cookie", "d=c")]).ok().unwrap();
        assert_eq!(r.body.as_slice(), &b"uploaded"[..]);
        // A file: URL: the file, as bun's fetch reads it; a data: URL: its data.
        let file = std::env::temp_dir().join(format!("slack-hub-api-test-{}", std::process::id()));
        std::fs::write(&file, b"on disk").unwrap();
        let file_url = reqwest::Url::from_file_path(&file).unwrap().to_string();
        assert_eq!(api.raw_get("the download", &file_url, &[]).ok().map(|r| (r.status, r.body)), Some((200, b"on disk".to_vec())));
        std::fs::remove_file(&file).unwrap();
        assert_eq!(message(api.raw_get("the download", &file_url, &[])), format!("ENOENT: no such file or directory, open '{}'", file.display()));
        assert_eq!(api.raw_get("the download", "data:text/plain;base64,aGk%3D", &[]).ok().map(|r| r.body), Some(b"hi".to_vec()));
        assert_eq!(api.raw_get("the download", "data:,a%20b", &[]).ok().map(|r| r.body), Some(b"a b".to_vec()));
        assert_eq!(message(api.raw_get("the download", "data:;base64,a", &[])), "Slack request failed on the download: no answer from null");
        // A user name and password in the URL: Basic authorization, as bun sends it.
        api.raw_get("the download", &format!("{}/files/creds", base.replace("://", "://u:p@")), &[]).ok().unwrap();
        assert_eq!(message(api.raw_get("the download", "not a url", &[])), "Slack request failed on the download: no answer from not a url");
        assert_eq!(message(api.raw_get("the download", &format!("{base}/files/x"), &[("Cookie", "d=\u{100}")])), format!("Slack request failed on the download: no answer from {base}"));
        let seen = seen.lock().unwrap();
        assert_eq!((seen[0].line.as_str(), seen[0].header("content-type"), seen[0].header("authorization"), seen[0].body.as_slice()), ("POST /api/upload-slot HTTP/1.1", Some("application/octet-stream"), None, &[0u8, 1, 255][..]));
        assert_eq!((seen[1].line.as_str(), seen[1].header("authorization"), seen[1].header("cookie")), ("GET /files/x HTTP/1.1", Some("Bearer xoxp-t"), Some("d=c")));
        assert_eq!((seen[2].line.as_str(), seen[2].header("authorization")), ("GET /files/creds HTTP/1.1", Some("Basic dTpw")));
    }

    #[test]
    fn redirects_are_followed_as_fetch_follows_them() {
        let (base, seen) = server(|r| match r.line.split(' ').nth(1).unwrap_or("") {
            "/same" => (302, vec![("location", "/final")], ""),
            // The same server under another name: another origin.
            "/other" => {
                let port = r.header("host").and_then(|h| h.rsplit(':').next()).unwrap_or("");
                (307, vec![("location", &*Box::leak(format!("http://localhost:{port}/final").into_boxed_str()))], "")
            }
            "/loop" => (302, vec![("location", "/loop")], ""),
            _ => (200, vec![], "done"),
        });
        let cfg = config(&base);
        let api = Api::new(&cfg).ok().unwrap();
        let auth = [("Authorization", "Bearer xoxp-t"), ("Cookie", "d=c")];
        assert_eq!(api.raw_get("the download", &format!("{base}/same"), &auth).ok().unwrap().body, b"done");
        assert_eq!(api.raw_get("the download", &format!("{base}/other"), &auth).ok().unwrap().body, b"done");
        assert_eq!(message(api.raw_get("the download", &format!("{base}/loop"), &[])), format!("Slack request failed on the download: no answer from {base}"));
        let r = api.raw_post("the upload", &format!("{base}/same"), "text/plain", b"x".to_vec()).ok().unwrap();
        assert_eq!(r.status, 200);
        let seen = seen.lock().unwrap();
        // Same origin: the headers go along. Another origin: they do not.
        assert_eq!((seen[1].line.as_str(), seen[1].header("authorization"), seen[1].header("cookie")), ("GET /final HTTP/1.1", Some("Bearer xoxp-t"), Some("d=c")));
        assert_eq!((seen[3].line.as_str(), seen[3].header("authorization"), seen[3].header("cookie")), ("GET /final HTTP/1.1", None, None));
        assert!(seen.iter().filter(|r| r.line.starts_with("GET /loop")).count() > 10);
        // A POST answered with a 302 goes on as a GET, without its body.
        let last = seen.last().unwrap();
        assert_eq!((last.line.as_str(), last.body.as_slice()), ("GET /final HTTP/1.1", &b""[..]));
    }

    /// A server on a free port that answers the first request of the first
    /// connection, then drops or stays silent; how many requests it saw.
    fn unreliable(silent: bool) -> (String, Arc<Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&seen);
        std::thread::spawn(move || {
            let mut kept = Vec::new();
            for (n, stream) in listener.incoming().flatten().enumerate() {
                let mut out = stream.try_clone().unwrap();
                let mut reader = BufReader::new(stream);
                let mut first = n == 0;
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 {
                        break;
                    }
                    let mut len = 0;
                    loop {
                        let mut h = String::new();
                        reader.read_line(&mut h).unwrap();
                        if let Some(v) = h.to_ascii_lowercase().strip_prefix("content-length:") {
                            len = v.trim().parse().unwrap();
                        }
                        if h.trim_end().is_empty() {
                            break;
                        }
                    }
                    reader.read_exact(&mut vec![0; len]).unwrap();
                    log.lock().unwrap().push(line.split(' ').next().unwrap().to_string());
                    if !first && (silent || n == 0) {
                        break;
                    }
                    first = false;
                    out.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 11\r\n\r\n{\"ok\":true}").unwrap();
                }
                if silent {
                    kept.push(out);
                }
            }
        });
        (base, seen)
    }

    #[test]
    fn a_dropped_read_is_repeated_once_and_a_write_never() {
        for (post, want) in [(false, vec!["GET", "GET", "GET"]), (true, vec!["GET", "POST"])] {
            let (base, seen) = unreliable(false);
            let cfg = config(&base);
            let api = Api::new(&cfg).ok().unwrap();
            api.get("xoxp-t", "a", &[], None).ok().unwrap();
            let r = if post { api.post("xoxp-t", "b", &json!({}), None) } else { api.get("xoxp-t", "b", &[], None) };
            assert_eq!(r.is_ok(), !post);
            assert_eq!(*seen.lock().unwrap(), want);
        }
    }

    #[test]
    fn a_silent_connection_is_given_up_on_and_nothing_is_repeated() {
        for post in [false, true] {
            let (base, seen) = unreliable(true);
            let cfg = config(&base);
            let mut api = Api::new(&cfg).ok().unwrap();
            api.idle = Duration::from_millis(400);
            api.get("xoxp-t", "a", &[], None).ok().unwrap();
            let at = Instant::now();
            let r = if post { api.post("xoxp-t", "b", &json!({}), None) } else { api.get("xoxp-t", "b", &[], None) };
            assert_eq!(message(r), format!("Slack request failed on b{}: no answer from {base}", if post { "" } else { "?" }));
            assert!(at.elapsed() < Duration::from_secs(60));
            assert_eq!(seen.lock().unwrap().len(), 2);
        }
    }

    #[test]
    fn a_proxy_that_cannot_be_used_stops_the_request() {
        let (base, seen) = server(|_| (200, vec![], r#"{"ok":true}"#));
        let cfg = Config::for_tests(&[("SLACK_API_BASE", &base), ("HTTP_PROXY", "http://u:p#w@127.0.0.1:9")]);
        let api = Api::new(&cfg).ok().unwrap();
        let m = message(api.get("xoxp-t", "auth.test", &[], None));
        assert!(m.contains("the proxy in HTTP_PROXY") && !m.contains("p#w"), "{m}");
        assert!(seen.lock().unwrap().is_empty());
    }
}
