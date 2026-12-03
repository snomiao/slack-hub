//! The Slack Web API as ts/slack.ts calls it: the same request, the same
//! errors (their text carries the query string), the same rate-limit waiting.
//!
//! A request that gets no answer, or an answer that is not JSON, is reported
//! by ts/slack.ts in words of its own (fetchOrSay, jsonOrSay). Before a write
//! is sent such a failure is `Fail::HandBack` and the invocation goes to the
//! JavaScript, which for a read simply does it again; once a write has gone
//! out (`out::commit_write`) nothing can be handed back, and the failure is
//! the TypeScript's error, word for word.

use crate::config::Config;
use crate::{js, out};
use reqwest::blocking::Response;
use serde_json::Value;

pub enum Fail {
    HandBack,
    /// An Error with this message.
    Error(String),
    /// ts/slack.ts RateLimitError.
    RateLimit { retry_after: f64, method: String },
}

impl Fail {
    /// `e.message`.
    pub fn message(&self) -> String {
        match self {
            Fail::HandBack => String::new(),
            Fail::Error(m) => m.clone(),
            Fail::RateLimit { retry_after, method } => format!("Slack rate limited on {method} — retry after {}s", js::num_to_string(*retry_after)),
        }
    }
}

pub type Res = Result<Value, Fail>;

/// How a request goes out: a GET, or a POST with this body.
enum How {
    Get,
    Post { content_type: &'static str, body: String },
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

/// A response read whole, as raw_get and raw_post give it. `reason` is the
/// standard reason phrase of the status: bun's `statusText` is the one the
/// server sent, which may differ, so a caller that prints it hands back
/// (before a write) unless the status is one it has proved.
#[allow(dead_code)] // shared infrastructure: no native command uses it yet (P5 onwards will)
pub struct Raw {
    pub status: u16,
    pub reason: Option<&'static str>,
    pub body: Vec<u8>,
}

/// `res.status === 429`: a RateLimitError with Retry-After (default 60).
fn rate_limited(res: &Response, method: &str) -> Option<Fail> {
    if res.status().as_u16() != 429 {
        return None;
    }
    let raw = header_value(res, "retry-after").unwrap_or_else(|| "60".to_string());
    let n = js::parse_int(&raw);
    Some(Fail::RateLimit { retry_after: if n.is_nan() { 60.0 } else { n }, method: method.to_string() })
}

/// `res.headers.get(name)`: every value of the header, joined with ", ".
fn header_value(res: &Response, name: &str) -> Option<String> {
    let values = res.headers().get_all(name).iter().map(|v| String::from_utf8_lossy(v.as_bytes()).into_owned()).collect::<Vec<_>>();
    (!values.is_empty()).then(|| values.join(", "))
}

/// A failure ts/slack.ts reports in its own words: handed back before a
/// write, that error after one.
fn said(message: String) -> Fail {
    if out::wrote() {
        Fail::Error(message)
    } else {
        Fail::HandBack
    }
}

/// ts/slack.ts originOf: the URL's origin, or the text when it is not a URL.
fn origin_of(url: &str) -> String {
    match reqwest::Url::parse(url) {
        Ok(u) => u.origin().ascii_serialization(),
        Err(_) => url.to_string(),
    }
}

/// fetchOrSay's error: `what` got no answer from `url`.
fn no_answer(what: &str, url: &str) -> Fail {
    said(format!("Slack request failed on {what}: no answer from {}", origin_of(url)))
}

/// jsonOrSay, as `await res.json()` reads it where the JavaScript gets a
/// value it can read `.ok` of. `null` is a TypeError in the runtime's words.
fn json_body(res: Response, what: &str) -> Res {
    let status = res.status().as_u16();
    let bytes = res.bytes().map_err(|_| said(format!("Slack request failed on {what}: the answer (HTTP {status}) was cut off")))?;
    let text = String::from_utf8_lossy(&bytes);
    // Response.text() decodes UTF-8 the WHATWG way, which drops a BOM.
    let text = text.strip_prefix('\u{FEFF}').unwrap_or(&text);
    let body: Value = serde_json::from_str(text).map_err(|_| said(format!("Slack error on {what}: the answer (HTTP {status}) is not JSON")))?;
    if body.is_null() {
        return Err(said("null is not an object (evaluating 'body.ok')".into()));
    }
    Ok(body)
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

#[allow(dead_code)] // shared infrastructure: no native command uses it yet (P5 onwards will)
fn raw(req: reqwest::blocking::RequestBuilder) -> Result<Raw, Fail> {
    let res = req.send().map_err(|_| Fail::HandBack)?;
    let status = res.status();
    let body = res.bytes().map_err(|_| Fail::HandBack)?.to_vec();
    Ok(Raw { status: status.as_u16(), reason: status.canonical_reason(), body })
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

pub struct Api<'a> {
    cfg: &'a Config,
    client: reqwest::blocking::Client,
    /// SLACK_RATELIMIT_WAIT_SEC, read when ts/slack.ts is imported: before the
    /// dotenv files are loaded, so only the process's own environment counts.
    wait_budget: f64,
}

impl<'a> Api<'a> {
    pub fn new(cfg: &'a Config) -> Result<Api<'a>, Fail> {
        let client = reqwest::blocking::Client::builder().build().map_err(|_| Fail::HandBack)?;
        let v = cfg.start_env.get("SLACK_RATELIMIT_WAIT_SEC").map_or(f64::NAN, js::string_to_number);
        let wait_budget = if v.is_finite() && v >= 0.0 { v } else { 120.0 };
        Ok(Api { cfg, client, wait_budget })
    }

    /// The configuration the client was made with.
    pub fn cfg(&self) -> &Config {
        self.cfg
    }

    fn base(&self) -> String {
        let b = self.cfg.env.get("SLACK_API_BASE").unwrap_or("https://slack.com/api");
        b.strip_suffix('/').unwrap_or(b).to_string()
    }

    /// The request as `fetch` sends it from callOnce, callSessionOnce and
    /// authScopes: the Authorization header, and the Cookie header when
    /// `cookie` is not empty.
    fn send(&self, token: &str, method: &str, how: &How, cookie: Option<&str>) -> Result<Response, Fail> {
        let url = format!("{}/{method}", self.base());
        let mut req = match how {
            How::Get => self.client.get(url),
            How::Post { content_type, body } => self.client.post(url).header("Content-Type", *content_type).body(body.clone()),
        };
        req = req.header("Authorization", format!("Bearer {token}"));
        if let Some(c) = cookie.filter(|c| !c.is_empty()) {
            req = req.header("Cookie", format!("d={c}"));
        }
        req.send().map_err(|_| no_answer(method, &format!("{}/{method}", self.base())))
    }

    /// `cookie ?? resolveCookie()` for a desktop token, and no cookie for any
    /// other: what callOnce and authScopes send.
    fn public_cookie(&self, token: &str, cookie: Option<&str>) -> Option<String> {
        if token.starts_with("xoxc-") {
            cookie.map(str::to_string).or_else(|| self.cfg.default_cookie())
        } else {
            None
        }
    }

    /// ts/slack.ts callOnce; `method` carries `?query` for a GET.
    fn call_once(&self, token: &str, method: &str, how: &How, cookie: Option<&str>) -> Res {
        let cookie = self.public_cookie(token, cookie);
        let res = self.send(token, method, how, cookie.as_deref())?;
        if let Some(e) = rate_limited(&res, method) {
            return Err(e);
        }
        let body = json_body(res, method)?;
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
        Err(Fail::Error(format!("Slack error on {method}: {err_s}")))
    }

    /// ts/slack.ts callSessionOnce: the internal API, which takes any token
    /// and the cookie only as given.
    #[allow(dead_code)] // shared infrastructure: no native command uses it yet (P5 onwards will)
    fn call_session_once(&self, token: &str, method: &str, how: &How, cookie: Option<&str>) -> Res {
        let res = self.send(token, method, how, cookie)?;
        if let Some(e) = rate_limited(&res, method) {
            return Err(e);
        }
        let body = json_body(res, method)?;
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
        Err(Fail::Error(format!("Slack error on {method}: {err_s}")))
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
                    out::commit();
                    sleep_ms(retry_after * 1000.0);
                }
                r => return r,
            }
        }
    }

    /// ts/slack.ts `get`: the params as a query string.
    pub fn get(&self, token: &str, method: &str, params: &[(&str, &str)], cookie: Option<&str>) -> Res {
        let method = format!("{method}?{}", query_string(params));
        self.wait(|| self.call_once(token, &method, &How::Get, cookie))
    }

    /// ts/slack.ts `post`: `JSON.stringify(body)` as an application/json
    /// body. A write calls `out::commit_write` before it.
    pub fn post(&self, token: &str, method: &str, body: &Value, cookie: Option<&str>) -> Res {
        let how = How::Post { content_type: "application/json", body: js::stringify(body) };
        self.wait(|| self.call_once(token, method, &how, cookie))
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
        let how = How::Post { content_type: "application/x-www-form-urlencoded", body: query_string(&fields) };
        self.wait(|| self.call_session_once(token, method, &how, cookie))
    }

    /// ts/slack.ts authScopes: auth.test fetched directly, outside
    /// withRateLimitWait (a 429 is thrown at once), with the scopes from its
    /// `x-oauth-scopes` header.
    #[allow(dead_code)] // shared infrastructure: no native command uses it yet (P5 onwards will)
    pub fn auth_scopes(&self, token: &str, cookie: Option<&str>) -> Result<AuthScopes, Fail> {
        let cookie = self.public_cookie(token, cookie);
        let res = self.send(token, "auth.test", &How::Get, cookie.as_deref())?;
        if let Some(e) = rate_limited(&res, "auth.test") {
            return Err(e);
        }
        let header = header_value(&res, "x-oauth-scopes").unwrap_or_default();
        let body = json_body(res, "auth.test")?;
        if !ok(&body) {
            return Err(Fail::Error(format!("Slack error on auth.test: {}", slack_error(&body).1)));
        }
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

    /// A bare `fetch(url, { headers })` (a download): no rate-limit wait, no
    /// JSON. `Fail::HandBack` where fetch would throw.
    #[allow(dead_code)] // shared infrastructure: no native command uses it yet (P5 onwards will)
    pub fn raw_get(&self, url: &str, headers: &[(&str, &str)]) -> Result<Raw, Fail> {
        let mut req = self.client.get(url);
        for &(k, v) in headers {
            req = req.header(k, v);
        }
        raw(req)
    }

    /// `fetch(url, { method: "POST", headers: { "Content-Type": … }, body })`
    /// (the upload slot): no Authorization, no rate-limit wait, no JSON.
    #[allow(dead_code)] // shared infrastructure: no native command uses it yet (P5 onwards will)
    pub fn raw_post(&self, url: &str, content_type: &str, body: Vec<u8>) -> Result<Raw, Fail> {
        raw(self.client.post(url).header("Content-Type", content_type).body(body))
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

    #[test]
    fn raw_requests_carry_only_what_they_are_given() {
        let (base, seen) = server(|_| (200, vec![], "uploaded"));
        let cfg = config(&base);
        let api = Api::new(&cfg).ok().unwrap();
        let r = api.raw_post(&format!("{base}/api/upload-slot"), "application/octet-stream", vec![0, 1, 255]).ok().unwrap();
        assert_eq!((r.status, r.reason, r.body.as_slice()), (200, Some("OK"), &b"uploaded"[..]));
        api.raw_get(&format!("{base}/files/x"), &[("Authorization", "Bearer xoxp-t"), ("Cookie", "d=c")]).ok().unwrap();
        let seen = seen.lock().unwrap();
        assert_eq!((seen[0].line.as_str(), seen[0].header("content-type"), seen[0].header("authorization"), seen[0].body.as_slice()), ("POST /api/upload-slot HTTP/1.1", Some("application/octet-stream"), None, &[0u8, 1, 255][..]));
        assert_eq!((seen[1].line.as_str(), seen[1].header("authorization"), seen[1].header("cookie")), ("GET /files/x HTTP/1.1", Some("Bearer xoxp-t"), Some("d=c")));
    }
}
