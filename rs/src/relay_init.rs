//! `slack relay init [dir]` and `slack relay health`: ts/relayInit.ts, as
//! ts/cli.ts dispatches them (8655-8693). Bare `relay`, `--help` and every
//! argument shape not parsed here stay with the JavaScript.
//!
//! `init` writes the relay Worker's folder and prints a fresh RELAY_TOKEN;
//! `health` GETs `<url>/health` (not under /api) with a 10 s time limit.

use crate::cli::{self, Kind, Opt, GLOBAL};
use crate::config::{Config, HandBack};
use crate::profiles_write as pw;
use crate::{js, js_fallback, out};
use serde_json::{json, Value};
#[cfg(unix)]
use std::path::{Path, PathBuf};

/// The wrangler the repo deploys worker/ with (worker/package.json).
const WRANGLER_VERSION: &str = "4.105.0";
/// worker/wrangler.jsonc's compatibility_date.
const COMPATIBILITY_DATE: &str = "2026-07-01";
const DEFAULT_DIR: &str = "slack-hub-relay";
const RELAY_DOCS_URL: &str = "https://github.com/snomiao/slack-hub/blob/main/worker/README.md";

const NAME: Opt = Opt { names: &["--name"], kind: Kind::Name };
const FORCE: Opt = Opt { names: &["--force"], kind: Kind::Flag };
const SLACK_HUB: Opt = Opt { names: &["--slack-hub"], kind: Kind::Name };
const URL: Opt = Opt { names: &["--url"], kind: Kind::Name };
const TOKEN: Opt = Opt { names: &["--token"], kind: Kind::Name };

struct InitOpts {
    dir: String,
    name: Option<String>,
    force: bool,
    slack_hub: Option<String>,
    workspace: Option<String>,
}

fn parse_init(args: &[String]) -> Option<InitOpts> {
    let p = cli::parse(args, &[&NAME, &FORCE, &SLACK_HUB, &GLOBAL[0], &GLOBAL[1]], 1)?;
    Some(InitOpts {
        dir: p.positionals.into_iter().next().unwrap_or_else(|| DEFAULT_DIR.into()),
        name: p.values[0].clone(),
        force: p.values[1].is_some(),
        slack_hub: p.values[2].clone(),
        workspace: p.values[3].clone(),
    })
}

struct HealthOpts {
    url: Option<String>,
    token: Option<String>,
    workspace: Option<String>,
}

fn parse_health(args: &[String]) -> Option<HealthOpts> {
    let p = cli::parse(args, &[&URL, &TOKEN, &GLOBAL[0], &GLOBAL[1]], 0)?;
    Some(HealthOpts { url: p.values[0].clone(), token: p.values[1].clone(), workspace: p.values[2].clone() })
}

/// `slack relay …`; `args[0]` is `relay`.
pub fn run(args: &[String]) -> ! {
    match js_fallback::attempt(|| answer(args).map_err(|HandBack| js_fallback::HandBack)) {
        Some(code) => out::exit(code),
        None => out::hand_back(),
    }
}

/// The exit code, after printing the answer; or a hand-back.
fn answer(args: &[String]) -> Result<i32, HandBack> {
    match args.get(1).map(String::as_str) {
        Some("init") => init(parse_init(&args[2..]).ok_or(HandBack)?),
        Some("health") => health(parse_health(&args[2..]).ok_or(HandBack)?),
        _ => Err(HandBack),
    }
}

// ─────────────────────────────── init ───────────────────────────────

/// `^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?$`.
fn valid_worker_name(name: &str) -> bool {
    let b = name.as_bytes();
    let ok = |c: &u8| c.is_ascii_lowercase() || c.is_ascii_digit();
    (1..=63).contains(&b.len()) && ok(&b[0]) && ok(&b[b.len() - 1]) && b.iter().all(|c| ok(c) || *c == b'-')
}

/// ts/relayInit.ts workerNameFrom: the folder's name, made a Worker name.
fn worker_name_from(root: &str) -> String {
    let base = root.rsplit('/').next().unwrap_or("");
    // `[^a-z0-9-]+` → "-": a run of other characters becomes one dash,
    // beside the dashes that were there.
    let (mut n, mut in_run) = (String::new(), false);
    for c in base.to_lowercase().chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' {
            n.push(c);
            in_run = false;
        } else if !in_run {
            n.push('-');
            in_run = true;
        }
    }
    let n = n.trim_matches('-');
    let n = &n[..n.len().min(63)];
    let n = n.trim_end_matches('-');
    if n.is_empty() { DEFAULT_DIR.to_string() } else { n.to_string() }
}

/// ts/relayInit.ts relayFiles: relative path → content, in writing order.
fn relay_files(name: &str, slack_hub: &str) -> Vec<(&'static str, String)> {
    let package_json = json!({
        "name": name,
        "private": true,
        "type": "module",
        "scripts": { "deploy": "wrangler deploy", "dev": "wrangler dev --local" },
        "dependencies": { "slack-hub": slack_hub },
        "devDependencies": { "wrangler": WRANGLER_VERSION },
        "engines": { "node": ">=22" },
    });
    let quoted = js::stringify_pretty(&Value::String(name.to_string()));
    vec![
        ("package.json", format!("{}\n", js::stringify_pretty(&package_json))),
        (
            "wrangler.jsonc",
            format!(
                "// slack-hub relay: Slack Events API -> doorbells for `slack stream`.
// Secrets (not in this file): wrangler secret put SLACK_SIGNING_SECRET / RELAY_TOKEN / SLACK_TEAM_ID (optional)
{{
  \"$schema\": \"node_modules/wrangler/config-schema.json\",
  \"name\": {quoted},
  \"main\": \"src/index.ts\",
  \"compatibility_date\": \"{COMPATIBILITY_DATE}\",
  \"durable_objects\": {{
    \"bindings\": [{{ \"name\": \"RELAY\", \"class_name\": \"Relay\" }}]
  }},
  \"migrations\": [{{ \"tag\": \"v1\", \"new_sqlite_classes\": [\"Relay\"] }}],
  // Request bodies are message events from possibly customer-facing channels:
  // keep Workers Logs off so nothing about them is persisted by the platform.
  \"observability\": {{ \"enabled\": false }}
}}
"
            ),
        ),
        (
            "src/index.ts",
            "// The relay lives in the slack-hub package. Relay (the Durable Object class)
// must be exported from this main module for the RELAY binding to find it.
export { default, Relay } from \"slack-hub/worker\";
"
            .to_string(),
        ),
        (".gitignore", "node_modules/\n.wrangler/\n.dev.vars*\n.env*\n".to_string()),
        ("README.md", readme(name)),
    ]
}

/// ts/relayInit.ts nextSteps.
fn next_steps(name: &str, token: Option<&str>) -> String {
    let tok = token.unwrap_or("<RELAY_TOKEN>");
    format!(
        "1. Node >= 22 (wrangler 4 needs it), then install:
     npm install
2. Log in to Cloudflare:
     npx wrangler login
   or set CLOUDFLARE_API_TOKEN (Workers Scripts: Edit) and CLOUDFLARE_ACCOUNT_ID.
3. Deploy, then set the secrets:
     npx wrangler deploy
     npx wrangler secret put SLACK_SIGNING_SECRET   # Slack app -> Basic Information -> Signing Secret
     npx wrangler secret put RELAY_TOKEN            # paste: {tok}
     npx wrangler secret put SLACK_TEAM_ID          # optional: accept one workspace only (T...)
4. In the Slack app -> Event Subscriptions: Enable Events, Request URL
     https://{name}.<your-subdomain>.workers.dev/slack/events
   and subscribe to bot events: message.channels, message.groups, message.im,
   app_mention (and message.mpim if the bot has mpim:history; reaction_added,
   with reactions:read, for `slack stream --reactions`). Save; reinstall if asked.
5. Where `slack stream` runs:
     export SLACK_RELAY_URL=https://{name}.<your-subdomain>.workers.dev
     export SLACK_RELAY_TOKEN={tok}
6. Check it:
     slack relay health        # or: curl -H \"Authorization: Bearer $SLACK_RELAY_TOKEN\" $SLACK_RELAY_URL/health
     slack stream -e .         # stderr says: relay connected (websocket)
"
    )
}

fn readme(name: &str) -> String {
    format!(
        "# {name}

A [slack-hub](https://github.com/snomiao/slack-hub) relay: a Cloudflare Worker
that turns Slack's Events API into a resumable doorbell stream for
`slack stream`. The code is the `slack-hub/worker` export; this folder only
configures and deploys it. Created by `slack relay init`.

## Set up

{}
`RELAY_TOKEN` is any long random string (`openssl rand -hex 32`); `slack relay init`
printed one. Keep it out of this folder: anyone holding it can watch when and
where messages are posted.

## Update

Bump `slack-hub` in package.json, `npm install`, `npx wrangler deploy`.
Storage survives redeploys; clients reconnect and resume.

Details (endpoints, privacy, protocol): {RELAY_DOCS_URL}
",
        next_steps(name, None)
    )
}

/// `pkg.version`: the version in the package.json of the package this
/// binary was installed with, where the TypeScript reads it.
fn package_version() -> Result<String, HandBack> {
    let root = js_fallback::package_root().ok_or(HandBack)?;
    let text = std::fs::read(root.join("package.json")).map_err(|_| HandBack)?;
    match serde_json::from_slice::<Value>(&text).map_err(|_| HandBack)? {
        Value::Object(m) => match m.get("version") {
            Some(Value::String(v)) => Ok(v.clone()),
            _ => Err(HandBack),
        },
        _ => Err(HandBack),
    }
}

/// `crypto.randomBytes(32).toString("hex")`.
fn relay_token() -> Result<String, HandBack> {
    use ring::rand::SecureRandom;
    let mut bytes = [0u8; 32];
    ring::rand::SystemRandom::new().fill(&mut bytes).map_err(|_| HandBack)?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

#[cfg(unix)]
fn writable(path: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let Ok(c) = std::ffi::CString::new(path.as_os_str().as_bytes()) else { return false };
    // SAFETY: a NUL-terminated path.
    unsafe { libc::access(c.as_ptr(), libc::W_OK) == 0 }
}

/// Whether writing the files can be expected to go through: anything that
/// would fail after a first file is written (a directory or a link where a
/// file goes, a `src` that is a file, a file or folder not writable) is left
/// to the JavaScript, before anything is written.
#[cfg(unix)]
fn preflight(root: &Path, files: &[(&'static str, String)]) -> Result<(), HandBack> {
    for dir in [root.to_path_buf(), root.join("src")] {
        match std::fs::metadata(&dir) {
            Ok(m) if m.is_dir() && writable(&dir) => {}
            Ok(_) => return Err(HandBack),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return Err(HandBack),
        }
    }
    for (rel, _) in files {
        let p = root.join(rel);
        match std::fs::symlink_metadata(&p) {
            Ok(m) if m.is_file() && writable(&p) => {}
            Ok(_) => return Err(HandBack),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return Err(HandBack),
        }
    }
    Ok(())
}

/// path.resolve and the files are written as on Linux and macOS.
#[cfg(not(unix))]
fn init(_: InitOpts) -> Result<i32, HandBack> {
    Err(HandBack)
}

/// ts/relayInit.ts initRelay, and initReport printed.
#[cfg(unix)]
fn init(o: InitOpts) -> Result<i32, HandBack> {
    let cfg = Config::load_for(o.workspace.as_deref())?;
    let cwd = cfg.cwd.to_str().ok_or(HandBack)?.to_string();
    let root = pw::resolve(&cfg.cwd, &o.dir);
    let name = match o.name {
        Some(n) => n,
        None => worker_name_from(&root),
    };
    if !valid_worker_name(&name) {
        out::err(&format!(
            "slack relay init: invalid worker name \"{name}\": use lowercase letters, digits and dashes (1-63 chars, no leading/trailing dash)"
        ));
        return Ok(2);
    }
    let spec = match o.slack_hub {
        Some(s) => s,
        None => format!("^{}", package_version()?),
    };
    let files = relay_files(&name, &spec);
    let root_path = PathBuf::from(&root);
    let existing: Vec<&str> = files.iter().map(|(f, _)| *f).filter(|f| pw::exists(&root_path.join(f))).collect();
    if !existing.is_empty() && !o.force {
        out::err(&format!("slack relay init: refusing to overwrite existing files in {root} (pass --force to replace them)"));
        for f in existing {
            out::err(&format!("  exists: {f}"));
        }
        return Ok(2);
    }
    preflight(&root_path, &files)?;
    let token = relay_token()?;
    for (rel, content) in &files {
        let p = root_path.join(rel);
        pw::mkdir_p(p.parent().unwrap_or(&root_path))?;
        pw::write(&p, content, None)?;
    }
    let rel = match root.strip_prefix(&format!("{cwd}/")) {
        Some(r) => r.to_string(),
        None => root.clone(),
    };
    let mut lines = vec![format!("Created {root} (worker \"{name}\"):")];
    lines.extend(files.iter().map(|(f, _)| format!("  {f}")));
    lines.extend([
        String::new(),
        "RELAY_TOKEN (generated now, not saved anywhere — copy it):".into(),
        format!("  {token}"),
        String::new(),
        "Next steps:".into(),
        format!("0. cd {rel}"),
        next_steps(&name, Some(&token)),
    ]);
    out::out(&lines.join("\n"));
    Ok(0)
}

// ─────────────────────────────── health ───────────────────────────────

/// What GET <url>/health got: a status and the body as `res.text()` decodes
/// it (UTF-8, a BOM dropped, bad bytes as U+FFFD).
enum Reply {
    Got(u16, String),
    /// `AbortSignal.timeout(10_000)` fired: bun's words for it.
    TimedOut,
}

/// The request bun's fetch makes, as far as this port can make the same one.
/// Anything else (another scheme, credentials in the URL, a redirect, a body
/// sent compressed, no answer) is the JavaScript's to report in its words.
fn get_health(target: &str, token: &str) -> Result<Reply, HandBack> {
    if !target.bytes().all(|b| (0x21..=0x7e).contains(&b) && b != b'\\') || !token.bytes().all(|b| (0x21..=0x7e).contains(&b)) {
        return Err(HandBack);
    }
    let url = reqwest::Url::parse(target).map_err(|_| HandBack)?;
    if !matches!(url.scheme(), "http" | "https") || !url.username().is_empty() || url.password().is_some() {
        return Err(HandBack);
    }
    let client = reqwest::blocking::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .map_err(|_| HandBack)?;
    let res = match client.get(url).header("authorization", format!("Bearer {token}")).send() {
        Ok(r) => r,
        Err(e) if e.is_timeout() => return Ok(Reply::TimedOut),
        Err(_) => return Err(HandBack),
    };
    let status = res.status().as_u16();
    if res.status().is_redirection() || res.headers().get("content-encoding").is_some_and(|v| v.as_bytes() != b"identity") {
        return Err(HandBack);
    }
    let bytes = match res.bytes() {
        Ok(b) => b,
        Err(e) if e.is_timeout() => return Ok(Reply::TimedOut),
        Err(_) => return Err(HandBack),
    };
    let text = String::from_utf8_lossy(&bytes);
    Ok(Reply::Got(status, text.strip_prefix('\u{FEFF}').unwrap_or(&text).to_string()))
}

/// `s.slice(0, n)` in UTF-16 code units; half a surrogate pair is written
/// as U+FFFD.
fn utf16_prefix(s: &str, n: usize) -> String {
    let units: Vec<u16> = s.encode_utf16().take(n).collect();
    String::from_utf16_lossy(&units)
}

/// ts/relayInit.ts relayHealth: 0 ok, 1 unhealthy or unreachable, 2 not
/// configured.
fn health(o: HealthOpts) -> Result<i32, HandBack> {
    let cfg = Config::load_for(o.workspace.as_deref())?;
    let url = o.url.or_else(|| cfg.env.get("SLACK_RELAY_URL").map(str::to_string)).unwrap_or_default();
    let token = o.token.or_else(|| cfg.env.get("SLACK_RELAY_TOKEN").map(str::to_string)).unwrap_or_default();
    if url.is_empty() || token.is_empty() {
        out::err("slack relay health: set SLACK_RELAY_URL and SLACK_RELAY_TOKEN (or pass --url / --token)");
        return Ok(2);
    }
    let target = format!("{}/health", url.trim_end_matches('/'));
    let (status, body) = match get_health(&target, &token)? {
        Reply::Got(s, b) => (s, b),
        Reply::TimedOut => {
            out::err(&format!("slack relay health: cannot reach {target}: The operation timed out."));
            return Ok(1);
        }
    };
    if status == 401 {
        out::err("slack relay health: 401 unauthorized — SLACK_RELAY_TOKEN does not match the relay's RELAY_TOKEN secret");
        return Ok(1);
    }
    if !(200..300).contains(&status) {
        let tail = if body.is_empty() { String::new() } else { format!(": {}", utf16_prefix(&body, 200)) };
        out::err(&format!("slack relay health: HTTP {status} from {target}{tail}"));
        return Ok(1);
    }
    match is_json(&body) {
        Some(true) => {}
        Some(false) => {
            out::err(&format!("slack relay health: not a slack-hub relay (non-JSON reply from {target})"));
            return Ok(1);
        }
        None => return Err(HandBack),
    }
    // JSON that serde_json does not take as JSON.parse does (numbers out of
    // range, lone surrogates, deep nesting), and `null`, whose `.ok` throws
    // a TypeError, are the JavaScript's.
    let json: Value = serde_json::from_str(&body).map_err(|_| HandBack)?;
    if json.is_null() {
        return Err(HandBack);
    }
    let text = js::stringify_pretty(&json);
    if js::get(Some(&json), "ok") == Some(&Value::Bool(true)) {
        out::out(&text);
        Ok(0)
    } else {
        out::err(&text);
        Ok(1)
    }
}

/// Whether `JSON.parse` accepts the text (ECMA-404, whitespace being tab,
/// LF, CR and space); `None` for nesting too deep to check here.
fn is_json(s: &str) -> Option<bool> {
    struct P<'a> {
        b: &'a [u8],
        i: usize,
    }
    impl P<'_> {
        fn ws(&mut self) {
            while matches!(self.b.get(self.i), Some(b' ' | b'\t' | b'\n' | b'\r')) {
                self.i += 1;
            }
        }
        fn eat(&mut self, lit: &[u8]) -> bool {
            if self.b[self.i..].starts_with(lit) {
                self.i += lit.len();
                true
            } else {
                false
            }
        }
        fn digits(&mut self) -> usize {
            let start = self.i;
            while self.b.get(self.i).is_some_and(u8::is_ascii_digit) {
                self.i += 1;
            }
            self.i - start
        }
        fn number(&mut self) -> bool {
            self.eat(b"-");
            if !self.eat(b"0") && (!self.b.get(self.i).is_some_and(|c| (b'1'..=b'9').contains(c)) || self.digits() == 0) {
                return false;
            }
            if self.eat(b".") && self.digits() == 0 {
                return false;
            }
            if self.eat(b"e") || self.eat(b"E") {
                if !self.eat(b"+") {
                    self.eat(b"-");
                }
                if self.digits() == 0 {
                    return false;
                }
            }
            true
        }
        fn string(&mut self) -> bool {
            self.i += 1;
            loop {
                match self.b.get(self.i) {
                    None => return false,
                    Some(b'"') => {
                        self.i += 1;
                        return true;
                    }
                    Some(b'\\') => {
                        self.i += 1;
                        match self.b.get(self.i) {
                            Some(b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't') => self.i += 1,
                            Some(b'u') => {
                                let hex = self.b.get(self.i + 1..self.i + 5);
                                if !hex.is_some_and(|h| h.iter().all(u8::is_ascii_hexdigit)) {
                                    return false;
                                }
                                self.i += 5;
                            }
                            _ => return false,
                        }
                    }
                    Some(c) if *c < 0x20 => return false,
                    Some(_) => self.i += 1,
                }
            }
        }
        fn value(&mut self, depth: usize) -> Option<bool> {
            if depth > 1000 {
                return None;
            }
            self.ws();
            let ok = match self.b.get(self.i) {
                Some(b'{') => {
                    self.i += 1;
                    self.ws();
                    if self.eat(b"}") {
                        return Some(true);
                    }
                    loop {
                        self.ws();
                        if self.b.get(self.i) != Some(&b'"') || !self.string() {
                            return Some(false);
                        }
                        self.ws();
                        if !self.eat(b":") || !self.value(depth + 1)? {
                            return Some(false);
                        }
                        self.ws();
                        if self.eat(b"}") {
                            break true;
                        }
                        if !self.eat(b",") {
                            break false;
                        }
                    }
                }
                Some(b'[') => {
                    self.i += 1;
                    self.ws();
                    if self.eat(b"]") {
                        return Some(true);
                    }
                    loop {
                        if !self.value(depth + 1)? {
                            return Some(false);
                        }
                        self.ws();
                        if self.eat(b"]") {
                            break true;
                        }
                        if !self.eat(b",") {
                            break false;
                        }
                    }
                }
                Some(b'"') => self.string(),
                Some(b't') => self.eat(b"true"),
                Some(b'f') => self.eat(b"false"),
                Some(b'n') => self.eat(b"null"),
                Some(b'-' | b'0'..=b'9') => self.number(),
                _ => false,
            };
            Some(ok)
        }
    }
    let mut p = P { b: s.as_bytes(), i: 0 };
    let ok = p.value(0)?;
    p.ws();
    Some(ok && p.i == p.b.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worker_names() {
        assert_eq!(worker_name_from("/a/slack-hub-relay"), "slack-hub-relay");
        assert_eq!(worker_name_from("/a/My Relay!"), "my-relay");
        assert_eq!(worker_name_from("/a/--x--y--"), "x--y");
        assert_eq!(worker_name_from("/a/x__-__y"), "x---y");
        assert_eq!(worker_name_from("/"), "slack-hub-relay");
        assert_eq!(worker_name_from("/a/日本"), "slack-hub-relay");
        assert_eq!(worker_name_from(&format!("/a/{}-b", "a".repeat(62))), "a".repeat(62));
        assert!(valid_worker_name("a") && valid_worker_name("a-1") && !valid_worker_name("-a") && !valid_worker_name("a-"));
        assert!(!valid_worker_name("") && !valid_worker_name("A") && !valid_worker_name(&"a".repeat(64)) && valid_worker_name(&"a".repeat(63)));
    }

    #[test]
    fn json_validity_is_json_parse() {
        for ok in ["{}", " [1, -0.5e+3, \"\\u00e9\\ud800\", true, false, null] ", "\"x\"", "0", "{\"a\":{\"b\":[]}}", "1E5"] {
            assert_eq!(is_json(ok), Some(true), "{ok}");
        }
        for bad in ["", "<html>", "{", "[1,]", "{\"a\":1,}", "01", "1.", ".5", "+1", "\"\t\"", "\"\\x\"", "NaN", "[1] x", "\u{feff}{}", "{a:1}", "'x'", "\"\\u12\""] {
            assert_eq!(is_json(bad), Some(false), "{bad:?}");
        }
        assert_eq!(is_json(&"[".repeat(2000)), None);
    }

    #[test]
    fn utf16_slices() {
        assert_eq!(utf16_prefix("a😀b", 2), "a\u{FFFD}");
        assert_eq!(utf16_prefix("abc", 200), "abc");
    }
}
