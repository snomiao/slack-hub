//! `slack relay init [dir]` and `slack relay health`: ts/relayInit.ts, as
//! ts/cli.ts dispatches them (8655-8693), with the options yargs.rs reads.
//!
//! `init` writes the relay Worker's folder and prints a fresh RELAY_TOKEN;
//! `health` GETs `<url>/health` (not under /api) with a 10 s time limit.
//! A relay that cannot be reached is reported in bun's words for the common
//! cases (a refused connection, a name that does not resolve), in plain
//! words otherwise.

use crate::cli;
use crate::config::{Config, HandBack};
use crate::middleware::Ready;
use crate::profiles_write as pw;
use crate::yargs::Argv;
use crate::{js, out};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

/// The wrangler the repo deploys worker/ with (worker/package.json).
const WRANGLER_VERSION: &str = "4.105.0";
/// worker/wrangler.jsonc's compatibility_date.
const COMPATIBILITY_DATE: &str = "2026-07-01";
const DEFAULT_DIR: &str = "slack-hub-relay";
const RELAY_DOCS_URL: &str = "https://github.com/snomiao/slack-hub/blob/main/worker/README.md";

struct InitOpts {
    dir: String,
    /// `dir` given more than once: `path.resolve` of an array throws.
    dir_twice: bool,
    name: Option<String>,
    force: bool,
    /// As given: an array (given more than once) goes into package.json as one.
    slack_hub: Option<Value>,
    workspace: Option<String>,
}

/// A string option: absent, or its text (an array, an option given more
/// than once, as a template literal writes it).
fn string(argv: &Argv, key: &str) -> Option<String> {
    match argv.get(key) {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.clone()),
        Some(v) => Some(js::to_string(Some(v))),
    }
}

fn twice(argv: &Argv, key: &str) -> bool {
    matches!(argv.get(key), Some(Value::Array(_)))
}

/// `relay init [dir] [--name n] [--force] [--slack-hub spec]`; `dir` has its default.
fn init_opts(argv: &Argv) -> InitOpts {
    InitOpts {
        dir: string(argv, "dir").unwrap_or_else(|| DEFAULT_DIR.into()),
        dir_twice: twice(argv, "dir"),
        name: string(argv, "name"),
        force: js::truthy(argv.get("force")),
        slack_hub: argv.get("slack-hub").filter(|v| !v.is_null()).cloned(),
        workspace: string(argv, "workspace"),
    }
}

struct HealthOpts {
    url: Option<String>,
    /// `--url` given more than once: `url.replace` of an array throws.
    url_twice: bool,
    token: Option<String>,
    workspace: Option<String>,
}

fn health_opts(argv: &Argv) -> HealthOpts {
    HealthOpts { url: string(argv, "url"), url_twice: twice(argv, "url"), token: string(argv, "token"), workspace: string(argv, "workspace") }
}

/// Prints the answer and exits with its code. `Err` only carries what
/// config.rs still leaves to the JavaScript (`-w`).
fn serve(command: impl FnOnce() -> Result<i32, HandBack>) -> ! {
    match command() {
        Ok(code) => out::exit(code),
        Err(HandBack) => out::hand_back(),
    }
}

/// `slack relay init` (main.rs' NATIVE table).
pub fn init(ready: &Ready, argv: &Argv) -> ! {
    serve(|| cmd_init(&ready.cfg, init_opts(argv)))
}

/// `slack relay health`.
pub fn health(ready: &Ready, argv: &Argv) -> ! {
    serve(|| cmd_health(&ready.cfg, health_opts(argv)))
}

// ─────────────────────────────── init ───────────────────────────────

/// `^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?$`.
fn valid_worker_name(name: &str) -> bool {
    let b = name.as_bytes();
    let ok = |c: &u8| c.is_ascii_lowercase() || c.is_ascii_digit();
    (1..=63).contains(&b.len()) && ok(&b[0]) && ok(&b[b.len() - 1]) && b.iter().all(|c| ok(c) || *c == b'-')
}

/// `path.basename(root)`: path.win32's on Windows.
fn basename(root: &str) -> String {
    if cfg!(windows) {
        return crate::nodepath::basename(root);
    }
    root.rsplit('/').next().unwrap_or("").to_string()
}

/// ts/relayInit.ts workerNameFrom: the folder's name, made a Worker name.
fn worker_name_from(root: &str) -> String {
    let base = basename(root);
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
fn relay_files(name: &str, slack_hub: &Value) -> Vec<(&'static str, String)> {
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
export { default, Relay } from \"slack-hub/worker/cloudflare\";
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
`slack stream`. The code is the `slack-hub/worker/cloudflare` export; this folder only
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

/// `crypto.randomBytes(32).toString("hex")`.
fn relay_token() -> String {
    use ring::rand::SecureRandom;
    let mut bytes = [0u8; 32];
    if ring::rand::SystemRandom::new().fill(&mut bytes).is_err() {
        cli::fail("slack relay init: the system gave no random bytes for RELAY_TOKEN");
    }
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// `path.resolve` of an array (`dir` given more than once).
const PATHS_NOT_A_STRING: &str = "The \"paths[0]\" property must be of type string, got array";

/// ts/relayInit.ts initRelay, and initReport printed. The files are written
/// in order, as the TypeScript writes them: one that cannot be (a folder
/// where it goes, `src` a file) is bun's error, after those before it.
fn cmd_init(cfg: &Config, o: InitOpts) -> Result<i32, HandBack> {
    cfg.check_workspace(o.workspace.as_deref())?;
    if o.dir_twice {
        cli::fail(PATHS_NOT_A_STRING);
    }
    let cwd = cfg.cwd.to_string_lossy().into_owned();
    let root = pw::resolve_path(&cfg.cwd, &o.dir);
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
    // `^${pkg.version}`: the version of the package this binary belongs
    // to, read where the TypeScript reads it, else the one it was built from.
    let spec = o.slack_hub.unwrap_or_else(|| Value::String(format!("^{}", crate::relay::version())));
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
    for (rel, content) in &files {
        let p = Path::new(&crate::browser::join(&[&root, rel])).to_path_buf();
        pw::mkdir_p(Path::new(&crate::browser::join(&[&p.to_string_lossy(), ".."])));
        pw::write(&p, content, None);
    }
    let token = relay_token();
    // As initReport tests it: `${cwd}/`, which a Windows path (with `\`)
    // never starts with, so there the folder is named by its whole path.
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
/// it (UTF-8, a BOM dropped, bad bytes as U+FFFD); or why there is none, as
/// the message after "cannot reach <url>: ".
enum Reply {
    Got(u16, String),
    Failed(String),
}

/// bun's fetch's words for a refused connection.
const REFUSED: &str = "ECONNREFUSED: Unable to connect. Is the computer able to access the url?";

/// The `Authorization` value as bun's fetch puts it on the wire: trimmed of
/// spaces and tabs, each character up to U+00FF a byte; `None` where fetch
/// throws (a character past U+00FF, NUL, CR, LF).
fn header_value(value: &str) -> Option<reqwest::header::HeaderValue> {
    let value = value.trim_matches([' ', '\t']);
    let bytes = value.chars().map(|c| u8::try_from(u32::from(c)).ok()).collect::<Option<Vec<u8>>>()?;
    if bytes.iter().any(|b| matches!(b, 0 | b'\r' | b'\n')) {
        return None;
    }
    reqwest::header::HeaderValue::from_bytes(&bytes).ok()
}

/// Why a request got no answer, in bun's words where they are known (a
/// refused connection, a name that does not resolve, a connection closed
/// before the answer), else in the error's own.
fn unreachable_reason(e: &reqwest::Error, host: &str) -> String {
    let mut chain: Vec<String> = Vec::new();
    let mut io_kind = None;
    let mut src: Option<&dyn std::error::Error> = Some(e);
    while let Some(s) = src {
        chain.push(s.to_string());
        if let Some(io) = s.downcast_ref::<std::io::Error>() {
            io_kind = Some(io.kind());
        }
        src = s.source();
    }
    let text = chain.join(": ").to_lowercase();
    if io_kind == Some(std::io::ErrorKind::ConnectionRefused) || text.contains("connection refused") || text.contains("actively refused") {
        return REFUSED.into();
    }
    if text.contains("dns error") || text.contains("failed to lookup address") || text.contains("no such host") || text.contains("name or service not known") || text.contains("nodename nor servname") {
        return format!("getaddrinfo ENOTFOUND {host}");
    }
    if matches!(io_kind, Some(std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::ConnectionAborted | std::io::ErrorKind::UnexpectedEof))
        || text.contains("connection closed before message completed")
    {
        return "The socket connection was closed unexpectedly. For more information, pass `verbose: true` in the second argument to fetch()".into();
    }
    match chain.last() {
        Some(last) => last.clone(),
        None => "the request failed".into(),
    }
}

/// GET <target> as bun's fetch does it here: redirects followed, the
/// Authorization header as fetch sends it, credentials in the URL taken out
/// of it (this request's own Authorization goes instead).
fn get_health(target: &str, token: &str) -> Reply {
    let Ok(mut url) = reqwest::Url::parse(target) else { return Reply::Failed("fetch() URL is invalid".into()) };
    if !matches!(url.scheme(), "http" | "https") {
        return Reply::Failed("the relay URL must be http:// or https://".into());
    }
    let _ = url.set_username("");
    let _ = url.set_password(None);
    let Some(auth) = header_value(&format!("Bearer {token}")) else { return Reply::Failed("Header 'authorization' has invalid value".into()) };
    let host = url.host_str().unwrap_or("").to_string();
    let client = match reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(10))
        .build()
    {
        Ok(c) => c,
        Err(e) => return Reply::Failed(unreachable_reason(&e, &host)),
    };
    let res = match client.get(url).header("authorization", auth).send() {
        Ok(r) => r,
        Err(e) if e.is_timeout() => return Reply::Failed("The operation timed out.".into()),
        Err(e) => return Reply::Failed(unreachable_reason(&e, &host)),
    };
    let status = res.status().as_u16();
    // This client asks for no compression (no Accept-Encoding), so a body
    // sent compressed anyway is one it does not read.
    if let Some(enc) = res.headers().get("content-encoding").map(|v| String::from_utf8_lossy(v.as_bytes()).trim().to_ascii_lowercase()) {
        if !enc.is_empty() && enc != "identity" {
            return Reply::Failed(format!("the answer is compressed ({enc}), which this slack does not decode"));
        }
    }
    let bytes = match res.bytes() {
        Ok(b) => b,
        Err(e) if e.is_timeout() => return Reply::Failed("The operation timed out.".into()),
        Err(e) => return Reply::Failed(unreachable_reason(&e, &host)),
    };
    let text = String::from_utf8_lossy(&bytes);
    Reply::Got(status, text.strip_prefix('\u{FEFF}').unwrap_or(&text).to_string())
}

/// `s.slice(0, n)` in UTF-16 code units; half a surrogate pair is written
/// as U+FFFD.
fn utf16_prefix(s: &str, n: usize) -> String {
    let units: Vec<u16> = s.encode_utf16().take(n).collect();
    String::from_utf16_lossy(&units)
}

/// A lone surrogate of the relay's JSON while it is held as a Rust string
/// (JSON.stringify writes it back as `\udXXX`).
fn lone_marker(unit: u16) -> String {
    format!("\u{0}lone-{unit:04x}\u{0}")
}

/// `JSON.stringify(json, null, 2)`, lone surrogates written as JavaScript
/// writes them.
fn stringify(json: &Value) -> String {
    let text = js::stringify_pretty(json);
    if !text.contains("\\u0000lone-") {
        return text;
    }
    let mut out = String::new();
    let mut rest = text.as_str();
    while let Some(i) = rest.find("\\u0000lone-") {
        out.push_str(&rest[..i]);
        let after = &rest[i + "\\u0000lone-".len()..];
        match (after.get(..4), after.get(4..10)) {
            (Some(hex), Some("\\u0000")) => {
                out.push_str("\\u");
                out.push_str(hex);
                rest = &after[10..];
            }
            _ => {
                out.push_str("\\u0000lone-");
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// ts/relayInit.ts relayHealth: 0 ok, 1 unhealthy or unreachable, 2 not
/// configured.
fn cmd_health(cfg: &Config, o: HealthOpts) -> Result<i32, HandBack> {
    cfg.check_workspace(o.workspace.as_deref())?;
    let url = o.url.or_else(|| cfg.env.get("SLACK_RELAY_URL").map(str::to_string)).unwrap_or_default();
    let token = o.token.or_else(|| cfg.env.get("SLACK_RELAY_TOKEN").map(str::to_string)).unwrap_or_default();
    if url.is_empty() || token.is_empty() {
        out::err("slack relay health: set SLACK_RELAY_URL and SLACK_RELAY_TOKEN (or pass --url / --token)");
        return Ok(2);
    }
    if o.url_twice {
        cli::fail("url.replace is not a function. (In 'url.replace(/\\/+$/, \"\")', 'url.replace' is undefined)");
    }
    let target = format!("{}/health", url.trim_end_matches('/'));
    let unreachable = |why: &str| -> Result<i32, HandBack> {
        out::err(&format!("slack relay health: cannot reach {target}: {why}"));
        Ok(1)
    };
    let (status, body) = match get_health(&target, &token) {
        Reply::Got(s, b) => (s, b),
        Reply::Failed(why) => return unreachable(&why),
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
    let Some(json) = crate::browser::js_json_parse(&body, &lone_marker) else {
        out::err(&format!("slack relay health: not a slack-hub relay (non-JSON reply from {target})"));
        return Ok(1);
    };
    // `json.ok` of null throws, inside the try: its TypeError is the reason.
    if json.is_null() {
        return unreachable("null is not an object (evaluating 'json.ok')");
    }
    let text = stringify(&json);
    let ok = js::get(Some(&json), "ok") == Some(&Value::Bool(true));
    if ok {
        out::out(&text);
    } else {
        out::err(&text);
    }
    // The relay's version against this CLI's (sdk/client.ts relayNotice).
    if let Some(note) = json.is_object().then(|| crate::relay::notice(&json, true)).flatten() {
        out::err(&format!("slack relay health: {note}"));
    }
    Ok(if ok { 0 } else { 1 })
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
    fn utf16_slices() {
        assert_eq!(utf16_prefix("a😀b", 2), "a\u{FFFD}");
        assert_eq!(utf16_prefix("abc", 200), "abc");
    }
}
