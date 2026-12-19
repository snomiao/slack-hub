//! `slack pinlog new|set|note|get|ls|pin`: a pinned status board in a Slack
//! channel (ts/pinlog.ts and the pinlog half of ts/cli.ts: the yargs
//! commands, `pick`, cmdPinlogCreate, cmdPinlogUpdate, cmdPinlogShow,
//! cmdPinlogList, cmdPinlogPin).
//!
//! The board's HEAD is a top-level message ending in a footer with the JST
//! minute it was last written (`_Pinlog · 最終更新 2026-10-08 15:10 JST ·
//! 更新はスレッドに_`); `set` edits it in place and posts the reason in its
//! thread, `note` posts only a reason. An update holds a lock file under
//! `~/.config/slack-cli/locks/` from the HEAD fetch to the log post, and
//! `set` reads the HEAD back (rs/src/readback.rs), exit 3 when Slack does not
//! show what was sent.
//!
//! What the TypeScript throws inside a subcommand is printed through
//! friendlySlackError (`fail`), exit 1; argument errors exit 2. Before the
//! first write anything this port cannot vouch for is handed back; from the
//! write on, every failure is reported here.

use crate::api::{Api, Fail};
use crate::attribution::{attribution_enabled, attribution_metadata, capture_attribution, Attribution};
use crate::config::{Config, HandBack};
use crate::delete::{confirms, require_bot_token, self_identity};
use crate::escapes::{escape_arg, sh_quote, unescape_arg};
use crate::gate::{self, SelfId};
use crate::jsre::Re;
use crate::middleware::Ready;
use crate::readback;
use crate::send::{self, Code, Stop};
use crate::sentlog::{record_sent, RecordSent};
use crate::yargs::Argv;
use crate::{escapes, js, newlines, out, quiet, resolve, target, urlguard};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

// ─────────────────────────────── the board ───────────────────────────────

/// The words every HEAD ends with.
pub const PINLOG_MARKER: &str = "Pinlog · 最終更新";

/// FOOTER_RE: the footer as the whole last line, underscores optional.
fn footer_source() -> String {
    format!(r"(^|\n+)_?{PINLOG_MARKER} \d{{4}}-\d{{2}}-\d{{2}} \d{{2}}:\d{{2}} JST · 更新はスレッドに_?[ \t]*\n*$")
}

thread_local! {
    static FOOTER_RE: Re = Re::new(&footer_source(), "").expect("FOOTER_RE");
    static STAMP_RE: Re = Re::new(r"(\d{4}-\d{2}-\d{2} \d{2}:\d{2} JST)", "").expect("STAMP_RE");
}

/// formatJst: `2026-10-08 15:10 JST` for a time in ms; `None` for one this
/// binary does not vouch for (an Invalid Date, a year outside 1900-9999).
pub fn format_jst(ms: f64) -> Result<String, String> {
    if !ms.is_finite() || ms.abs() > 8.64e15 {
        return Err("date value is not finite in DateTimeFormat formatToParts()".into());
    }
    // From the Gregorian calendar's first day (ICU's calendar is Julian
    // before it) to the last year of four digits.
    let out_of_range = || format!("Error: the time {} is outside the years 1583 to 9999, which this command shows", js::num_to_string(ms));
    let tz = jiff::tz::TimeZone::get("Asia/Tokyo").map_err(|_| out_of_range())?;
    let t = jiff::Timestamp::from_millisecond(ms.trunc() as i64).map_err(|_| out_of_range())?.to_zoned_datetime(tz);
    if !(1583..=9999).contains(&t.year()) {
        return Err(out_of_range());
    }
    Ok(format!("{}-{:02}-{:02} {:02}:{:02} JST", t.year(), t.month(), t.day(), t.hour(), t.minute()))
}

/// pinlogFooter.
pub fn pinlog_footer(stamp: &str) -> String {
    format!("_{PINLOG_MARKER} {stamp} · 更新はスレッドに_")
}

/// The footer's match in `text`: its code-unit range.
fn footer_match(text: &str) -> Option<(Vec<u16>, usize, usize)> {
    let u = crate::jsre::utf16(text);
    let m = FOOTER_RE.with(|re| re.exec(&u, 0))?;
    Some((u, m.start, m.end))
}

/// isPinlogHead.
pub fn is_pinlog_head(text: &str) -> bool {
    footer_match(text).is_some()
}

/// stripPinlogFooter: the state without its footer.
pub fn strip_pinlog_footer(text: &str) -> String {
    match footer_match(text) {
        None => text.to_string(),
        Some((u, a, b)) => {
            let mut out = u[..a].to_vec();
            out.extend_from_slice(&u[b..]);
            String::from_utf16_lossy(&out)
        }
    }
}

/// composeHead: the state (any footer it carries replaced), a blank line,
/// the footer.
pub fn compose_head(state: &str, stamp: &str) -> String {
    format!("{}\n\n{}", strip_pinlog_footer(state).trim_end_matches(js::is_space), pinlog_footer(stamp))
}

/// headUpdatedAt: the stamp in the trailing footer.
pub fn head_updated_at(text: &str) -> Option<String> {
    let (u, a, b) = footer_match(text)?;
    let footer = &u[a..b];
    STAMP_RE.with(|re| re.exec(footer, 0).and_then(|m| m.text(footer, 1)))
}

/// pinlogId.
pub fn pinlog_id(channel: &str, ts: &str) -> String {
    format!("{channel}:{ts}")
}

/// parsePinlogId: `C00000001:1700000000.000100` → its parts.
pub fn parse_pinlog_id(s: &str) -> Option<(String, String)> {
    let (ch, ts) = s.split_once(':')?;
    let b = ch.as_bytes();
    let ch_ok = matches!(b.first(), Some(b'C' | b'D' | b'G')) && b.len() >= 9 && b[1..].iter().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit());
    let t = ts.as_bytes();
    let ts_ok = t.len() == 17 && t[10] == b'.' && t.iter().enumerate().all(|(i, c)| i == 10 || c.is_ascii_digit());
    (ch_ok && ts_ok).then(|| (ch.to_string(), ts.to_string()))
}

/// pinlogFirstLine: a board's first non-empty state line, for listings.
fn pinlog_first_line(text: &str) -> String {
    let stripped = strip_pinlog_footer(text);
    let first = stripped.split('\n').find(|l| !js::trim(l).is_empty()).unwrap_or("");
    js::slice_utf16(&gate::strip_terminal_controls(first), 80)
}

/// slackUnescape.
fn slack_unescape(s: &str) -> String {
    s.replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&")
}

/// tsJst: `formatJst(new Date(Number(ts.split(".")[0]) * 1000))`.
fn ts_jst(ts: &str) -> Result<String, String> {
    format_jst(js::string_to_number(ts.split('.').next().unwrap_or("")) * 1000.0)
}

// ─────────────────────────────── the lock ───────────────────────────────

/// Why a lock was not taken.
enum LockFail {
    /// LockBusyError: who holds it.
    Busy(String),
    /// A file-system error, as bun's fs functions word it.
    Other(String),
}

fn fs_fail(e: &std::io::Error, syscall: &str, path: Option<&Path>) -> LockFail {
    LockFail::Other(crate::profiles_write::fs_message(e, syscall, path))
}

/// `mkdirSync(dir, { recursive: true })`'s error: ENOTDIR where a directory
/// on the way is a file (on Windows too, where the system says otherwise).
fn mkdir_fail(e: &std::io::Error, dir: &Path) -> LockFail {
    if dir.ancestors().skip(1).any(|a| a.exists() && !a.is_dir()) {
        return LockFail::Other(format!("ENOTDIR: not a directory, mkdir '{}'", dir.display()));
    }
    fs_fail(e, "mkdir", Some(dir))
}

/// `process.kill(pid, 0)` succeeded, or failed with EPERM; `None` for a pid
/// no process can have (past i32), which process.kill refuses with another
/// error than EPERM: not alive.
#[cfg(unix)]
fn pid_alive(pid: &str) -> Option<bool> {
    let n: i32 = pid.parse().ok()?;
    // SAFETY: kill with signal 0 only checks.
    let r = unsafe { libc::kill(n, 0) };
    Some(r == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM))
}

/// On Windows libuv's kill(pid, 0), as bun's process.kill runs it there.
#[cfg(windows)]
fn pid_alive(pid: &str) -> Option<bool> {
    let n: i32 = pid.parse().ok()?;
    Some(crate::stream::pid_alive(f64::from(n)))
}

#[cfg(not(any(unix, windows)))]
fn pid_alive(_: &str) -> Option<bool> {
    None
}

/// The pid at the start of a lock's content (`/^pid=(\d+)/`).
fn holder_pid(content: &str) -> Option<&str> {
    let rest = content.strip_prefix("pid=")?;
    let end = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
    (end > 0).then(|| &rest[..end])
}

/// holderAlive: is the process that wrote a lock still running? Unknown →
/// yes.
fn holder_alive(content: &str) -> Result<bool, LockFail> {
    match holder_pid(content) {
        None => Ok(true),
        Some(pid) => Ok(pid_alive(pid).unwrap_or(false)),
    }
}

fn nonce() -> String {
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let mut n = (t ^ (u128::from(std::process::id()) << 64)) % 36u128.pow(11);
    let mut s = String::new();
    while n > 0 {
        s.insert(0, char::from_digit((n % 36) as u32, 36).unwrap_or('0'));
        n /= 36;
    }
    format!("{s}{}", quiet::now_ms())
}

fn age_ms(path: &Path) -> Option<f64> {
    let m = std::fs::metadata(path).ok()?.modified().ok()?;
    let mtime = m.duration_since(std::time::UNIX_EPOCH).ok()?.as_millis() as f64;
    Some(quiet::now_ms() as f64 - mtime)
}

fn create_new(path: &Path) -> std::io::Result<std::fs::File> {
    std::fs::OpenOptions::new().write(true).create_new(true).open(path)
}

/// breakStaleLock: remove `path` only while it still holds `dead`, under a
/// `.break` mutex file.
fn break_stale_lock(path: &Path, dead: &str) -> Result<(), LockFail> {
    let mut mutex = path.as_os_str().to_owned();
    mutex.push(".break");
    let mutex = PathBuf::from(mutex);
    let mine = format!("pid={} nonce={}\n", std::process::id(), nonce());
    let mut f = match create_new(&mutex) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            // Another breaker holds it: leave it, unless its owner is gone.
            if let Ok(held) = std::fs::read_to_string(&mutex) {
                let stale = if holder_pid(&held).is_some() { !holder_alive(&held)? } else { age_ms(&mutex).is_some_and(|a| a > 10_000.0) };
                if stale && std::fs::read_to_string(&mutex).is_ok_and(|h| h == held) {
                    let _ = std::fs::remove_file(&mutex);
                }
            }
            return Ok(());
        }
        Err(e) => return Err(fs_fail(&e, "open", Some(&mutex))),
    };
    use std::io::Write;
    if let Err(e) = f.write_all(mine.as_bytes()) {
        return Err(fs_fail(&e, "write", None));
    }
    if std::fs::read_to_string(path).is_ok_and(|c| c == dead) {
        let _ = std::fs::remove_file(path);
    }
    drop(f);
    if std::fs::read_to_string(&mutex).is_ok_and(|c| c == mine) {
        let _ = std::fs::remove_file(&mutex);
    }
    Ok(())
}

/// acquireLock(key): an exclusive lock file under `dir`, released when the
/// process ends (out::at_exit) while it still holds this run's content.
fn acquire_lock(dir: &Path, key: &str) -> Result<(), LockFail> {
    const STALE_MS: f64 = 120_000.0;
    std::fs::create_dir_all(dir).map_err(|e| mkdir_fail(&e, dir))?;
    let name: String = key.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') { c } else { '_' }).collect();
    let path = dir.join(format!("{name}.lock"));
    let since = crate::schedule::iso_string(quiet::now_ms() as f64).unwrap_or_default();
    let content = format!("pid={} since={since} nonce={}\n", std::process::id(), nonce());
    for _ in 0..3 {
        match create_new(&path) {
            Ok(mut f) => {
                use std::io::Write;
                if let Err(e) = f.write_all(content.as_bytes()) {
                    let _ = std::fs::remove_file(&path);
                    return Err(fs_fail(&e, "write", None));
                }
                drop(f);
                let (p, c) = (path.clone(), content.clone());
                out::at_exit(move || {
                    if std::fs::read_to_string(&p).is_ok_and(|now| now == c) {
                        let _ = std::fs::remove_file(&p);
                    }
                });
                return Ok(());
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                let (Ok(existing), Some(age)) = (std::fs::read(&path), age_ms(&path)) else { continue };
                let existing = String::from_utf8_lossy(&existing).into_owned();
                let dead = if holder_pid(&existing).is_some() { !holder_alive(&existing)? } else { age > STALE_MS };
                if dead {
                    break_stale_lock(&path, &existing)?;
                    continue;
                }
                let holder = strip_nonce(js::trim(&existing));
                return Err(LockFail::Busy(if holder.is_empty() { "another process".into() } else { holder }));
            }
            Err(e) => return Err(fs_fail(&e, "open", Some(&path))),
        }
    }
    Err(LockFail::Busy("another process".into()))
}

/// `s.replace(/ nonce=\S+/, "")`: the first ` nonce=` followed by a
/// non-space, through its run of non-spaces.
fn strip_nonce(s: &str) -> String {
    let mut from = 0;
    while let Some(i) = s[from..].find(" nonce=").map(|i| i + from) {
        let rest = &s[i + 7..];
        let end = rest.find(js::is_space).unwrap_or(rest.len());
        if end > 0 {
            return format!("{}{}", &s[..i], &rest[end..]);
        }
        from = i + 1;
    }
    s.to_string()
}

// ─────────────────────────────── shared steps ───────────────────────────────

/// `fail`: what a subcommand throws, through friendlySlackError; exit 1.
fn thrown(e: Stop) -> ! {
    match e {
        Stop::HandBack => send::hand_back(),
        Stop::Error(m) => {
            out::err(&gate::friendly_slack_error(&m));
            out::exit(1)
        }
    }
}

/// The token (and cookie) `pick` chose, for reads and writes alike.
struct Picked {
    token: String,
    cookie: Option<String>,
    as_bot: bool,
}

/// pick: `--as-bot` acts with the bot token (refused when `-w` names
/// another workspace than the bot's); otherwise the `-w` user token.
fn pick(api: &Api, ready: &Ready, argv: &Argv) -> Picked {
    let user_token = send::token_of(ready);
    if js::truthy(argv.get("as-bot")) {
        let bot = require_bot_token(ready);
        if let Some(Value::String(w)) = argv.get("workspace") {
            ready.tok();
            // Promise.all: both are asked, then the first failure counts.
            let (u, b) = match (api.auth_scopes(&user_token, ready.cookie.as_deref()), api.auth_scopes(&bot, None)) {
                (Ok(u), Ok(b)) => (u.url, b.url),
                (Err(Fail::HandBack), _) | (_, Err(Fail::HandBack)) => send::hand_back(),
                (Err(e), _) | (_, Err(e)) => crate::cli::fail(&e.message()),
            };
            if !js::strict_eq(Some(&u), Some(&b)) {
                out::err(&format!(
                    "Error: --as-bot acts with SLACK_BOT_TOKEN, which belongs to {}, but -w {w} is {}.\n  Drop -w, or set SLACK_BOT_TOKEN to that workspace's bot token.",
                    js::to_string(Some(&b)),
                    js::to_string(Some(&u))
                ));
                out::exit(2);
            }
        }
        return Picked { token: bot, cookie: None, as_bot: true };
    }
    ready.tok();
    Picked { token: user_token, cookie: ready.cookie.clone().filter(|c| !c.is_empty()), as_bot: false }
}

/// The recovery commands' ` -w '<ws>' --as-bot` tail.
fn bot_tail(workspace: Option<&str>, as_bot: bool) -> String {
    format!("{}{}", workspace.map(|w| format!(" -w {}", sh_quote(w))).unwrap_or_default(), if as_bot { " --as-bot" } else { "" })
}

/// guardUrlBoundaries(text, allow): a warning on stderr, or the thrown Error.
fn guard(text: &str, allow: bool) -> Result<(), Stop> {
    let mut warn = |m: &str| out::err(m);
    urlguard::guard_url_boundaries(text, allow, &mut warn, &urlguard::ALL_SIDES, true).map_err(Stop::Error)
}

/// pinlogCheckSize: Slack truncates `text` past 40,000 characters.
fn check_size(what: &str, text: &str) {
    let n = js::utf16_len(text);
    if n > 40_000 {
        out::err(&format!("Error: the {what} is {n} characters; Slack truncates past 40000. Shorten it — move detail to a linked page."));
        out::exit(2)
    }
}

/// pinlogWriteRejected: did this failed write DEFINITELY not land?
fn write_rejected(e: &Fail) -> bool {
    if matches!(e, Fail::RateLimit { .. }) {
        return true;
    }
    let raw = e.message();
    let Ok(re) = Re::new(r"Slack error on \S+: (\w+)", "") else { return false };
    let u = crate::jsre::utf16(&raw);
    match re.exec(&u, 0).and_then(|m| m.text(&u, 1)) {
        Some(code) => !["internal_error", "fatal_error", "request_timeout", "service_unavailable"].contains(&code.as_str()),
        None => false,
    }
}

/// The message of a failure a helper returns, whichever error type it uses.
trait ErrText {
    fn text(&self) -> String;
}

impl ErrText for Fail {
    fn text(&self) -> String {
        self.message()
    }
}

impl ErrText for HandBack {
    fn text(&self) -> String {
        String::new()
    }
}

fn friendly(e: &Fail) -> String {
    gate::friendly_slack_error(&e.message())
}

/// pinlogQuietWarning: the quiet-hours line as a warning, or `None` outside
/// them. Worked out before any write, so a zone this binary cannot vouch for
/// still hands back.
fn quiet_warning(cfg: &Config, now_ms: i64, what: &str) -> Result<Option<String>, HandBack> {
    let n = quiet::quiet_hours_notice(&|k| cfg.env.get(k).map(str::to_string), now_ms, None)?;
    Ok(n.filter(|n| n.contains("QUIET HOURS")).map(|_| format!("⚠ Quiet hours (JST): {what}.")))
}

/// The HEAD for `state` at `now_ms`.
fn head_at(state: &str, now_ms: i64) -> Result<String, Stop> {
    Ok(compose_head(state, &format_jst(now_ms as f64).map_err(Stop::Error)?))
}

/// The preview lines of a multi-line text: `  ` and the line, controls
/// stripped.
fn indented(text: &str) -> impl Iterator<Item = String> + '_ {
    text.split('\n').map(|l| format!("  {}", gate::strip_terminal_controls(l)))
}

/// `argv[key]` as the handler reads a string (`send::arg_str`).
fn opt(argv: &Argv, key: &str) -> Option<String> {
    send::arg_str(argv, key)
}

/// pinlogStateArg with `--file`: the file (`-`: stdin) without its trailing
/// newlines; a file that cannot be read is the TypeScript's exit 2.
fn state_from_file(file: &str) -> String {
    let bytes = if file == "-" {
        escapes::stdin_bytes()
    } else {
        match std::fs::read(file) {
            Ok(b) => b,
            Err(e) => {
                // ENOENT; on Windows ERROR_FILE_NOT_FOUND, and for the empty
                // path ERROR_PATH_NOT_FOUND, both ENOENT to bun.
                let missing = e.raw_os_error() == Some(2) || (cfg!(windows) && file.is_empty() && e.raw_os_error() == Some(3));
                let why = match (missing, file.is_empty()) {
                    (true, true) => "ENOENT: no such file or directory, open".to_string(),
                    (true, false) => format!("ENOENT: no such file or directory, open '{file}'"),
                    _ if crate::settings::is_dir_read(&e, file) => "EISDIR: illegal operation on a directory, read".to_string(),
                    _ => crate::profiles_write::fs_message(&e, "open", Some(Path::new(file))),
                };
                out::err(&format!("Error: cannot read --file {file}: {why}"));
                out::exit(2)
            }
        }
    };
    String::from_utf8_lossy(&bytes).trim_end_matches('\n').to_string()
}

/// resolvePinlogTarget: `C…:ts`, `#chan:ts` or a permalink → (channel, ts,
/// ref); a channel alone is the TypeScript's exit 2.
fn resolve_pinlog_target(api: &Api, token: &str, target_s: &str, cookie: Option<&str>) -> Result<(String, String, String), Stop> {
    if let Some((ch, ts)) = parse_pinlog_id(target_s) {
        return Ok((ch.clone(), ts, ch));
    }
    let r = target::split_ref_ts(target_s).map_err(Stop::Error)?;
    let Some(ts) = r.ts.filter(|t| !t.is_empty()) else {
        out::err(&format!(
            "Error: {} is a channel, not a board — pass the board's permalink, #chan:ts, or the id `new` printed (C…:ts). Boards in a channel:  slack pinlog ls {}",
            gate::strip_terminal_controls(target_s),
            sh_quote(target_s)
        ));
        out::exit(2)
    };
    Ok((resolve::resolve_channel(api, token, &r.r#ref, cookie)?, ts, r.r#ref))
}

/// The boards among the last `limit` messages of a channel (pinlogsIn), and
/// how many messages were looked at.
fn pinlogs_in(api: &Api, token: &str, channel: &str, limit: f64, cookie: Option<&str>) -> Result<(Vec<Value>, usize), Stop> {
    let mut scanned = 0usize;
    let mut cursor: Option<String> = None;
    let mut found = Vec::new();
    loop {
        // Math.min: NaN (a --limit given twice) stays NaN.
        let left = limit - scanned as f64;
        let n = js::num_to_string(if left.is_nan() { left } else { 200f64.min(left) });
        let mut params = vec![("channel", channel), ("limit", n.as_str())];
        if let Some(c) = &cursor {
            params.push(("cursor", c));
        }
        let mut page = api.get(token, "conversations.history", &params, cookie)?;
        newlines::repair_messages(&mut page)?;
        let msgs = js::array(js::get(Some(&page), "messages"));
        scanned += msgs.len();
        found.extend(msgs.iter().filter(|m| gate::string(Some(m), "text").is_some_and(is_pinlog_head)).cloned());
        cursor = match js::get(js::get(Some(&page), "response_metadata").filter(|v| v.is_object()), "next_cursor") {
            Some(Value::String(c)) if !c.is_empty() => Some(c.clone()),
            _ => None,
        };
        if cursor.is_none() || scanned as f64 >= limit {
            return Ok((found, scanned));
        }
    }
}

/// The message at `ts` as a reply list holds it (`String(m.ts) === ts`).
fn find_ts<'a>(msgs: &'a [Value], ts: &str) -> Option<&'a Value> {
    msgs.iter().filter(|m| m.is_object()).find(|m| js::to_string(js::get(Some(m), "ts")) == ts)
}

/// fetchPinlogHead: the HEAD message, or the TypeScript's exit 1.
fn fetch_pinlog_head(api: &Api, token: &str, channel: &str, ts: &str, cookie: Option<&str>) -> Result<Value, Stop> {
    let mut resp = api.get(token, "conversations.replies", &[("channel", channel), ("ts", ts), ("limit", "1")], cookie)?;
    newlines::repair_messages(&mut resp)?;
    match find_ts(js::array(js::get(Some(&resp), "messages")), ts) {
        Some(m) => Ok(m.clone()),
        None => {
            out::err(&format!("Error: no message at ts={ts} in {channel}."));
            out::exit(1)
        }
    }
}

/// ts/slack.ts send with `plain`: `{channel, text[, thread_ts]}` (and the
/// metadata), its `ts ?? ""`.
fn post_plain(api: &Api, token: &str, channel: &str, text: &str, thread_ts: Option<&Value>, metadata: Option<Value>, cookie: Option<&str>) -> Result<Value, Fail> {
    let mut body = Map::new();
    body.insert("channel".into(), Value::from(channel));
    body.insert("text".into(), Value::from(text));
    if let Some(t) = thread_ts {
        body.insert("thread_ts".into(), t.clone());
    }
    let resp = send::post_with_metadata(api, token, "chat.postMessage", body, metadata, cookie)?;
    Ok(js::coalesce(js::get(Some(&resp), "ts"), None).cloned().unwrap_or_else(|| Value::String(String::new())))
}

/// sentAttribution(kind): the metadata to post, and what records the row
/// (for the acting identity: its team, and whether it is the bot).
struct Attr<'a> {
    kind: &'static str,
    at: Option<Attribution>,
    me: Option<&'a SelfId>,
    as_bot: bool,
}

impl<'a> Attr<'a> {
    fn new(cfg: &Config, kind: &'static str, me: Option<&'a SelfId>, as_bot: bool) -> Attr<'a> {
        Attr { kind, at: attribution_enabled(cfg).then(|| capture_attribution(cfg)), me, as_bot }
    }
    fn metadata(&self) -> Option<Value> {
        self.at.as_ref().map(|a| attribution_metadata(self.kind, a))
    }
    fn record(&self, cfg: &Config, channel: &str, target: &str, ts: &str, text: &str) {
        if let Some(a) = &self.at {
            let team = self.me.map(|s| s.team.as_str());
            record_sent(cfg, &RecordSent { kind: self.kind, team, channel, target: Some(target), ts, thread_ts: None, permalink: None, text, as_bot: self.as_bot, attribution: a });
        }
    }
}

fn self_user(me: Option<&SelfId>) -> &str {
    me.map_or("", |s| s.user_id.as_str())
}

// ─────────────────────────────── pinlog new ───────────────────────────────

struct CreateArgs {
    target: String,
    workspace: Option<String>,
    state: String,
    log: Option<String>,
    code: Option<Code>,
    cookie: Option<String>,
    as_bot: bool,
    allow_url_adjacent: bool,
}

/// cmdPinlogCreate.
fn cmd_create(api: &Api, cfg: &Config, token: &str, a: &CreateArgs) -> Result<(), Stop> {
    let cookie = a.cookie.as_deref();
    let r = target::split_ref_ts(&a.target).map_err(Stop::Error)?;
    if r.ts.as_deref().is_some_and(|t| !t.is_empty()) || parse_pinlog_id(&a.target).is_some() {
        out::err(&format!(
            "Error: `pinlog new` posts a NEW board — pass a channel (#chan or C…), not a message.\n  To change an existing board:  slack pinlog set {} '<new state>' '<reason>'",
            sh_quote(&a.target)
        ));
        out::exit(2);
    }
    if js::trim(&a.state).is_empty() {
        out::err("Error: the initial state is empty — a board has to say something.");
        out::exit(2);
    }
    guard(&a.state, a.allow_url_adjacent)?;
    if let Some(log) = &a.log {
        guard(log, a.allow_url_adjacent)?;
        check_size("reason", log);
    }
    let bot = bot_tail(a.workspace.as_deref(), a.as_bot);
    let channel_id = resolve::resolve_channel(api, token, &r.r#ref, cookie)?;
    let me = self_identity(api, token, cookie)?;
    let code = gate::safety_code(&["pinlog-create", &channel_id, &a.state, a.log.as_deref().unwrap_or(""), self_user(me.as_ref())]);
    let now = quiet::now_ms();
    let head = head_at(&a.state, now)?;
    check_size("HEAD (state + footer)", &head);
    if !confirms(a.code.as_ref(), &code) {
        let dest = gate::dest_label(api, token, &channel_id, &r.r#ref, cookie);
        let (existing, _) = pinlogs_in(api, token, &channel_id, 200.0, cookie)?;
        let mut lines = vec![
            "--- New pinlog -------------------------------".to_string(),
            gate::from_line(me.as_ref(), a.as_bot, None),
            format!("  → {dest} — NEW top-level message, then pinned"),
        ];
        if existing.is_empty() {
            lines.push("  (no other boards in the last 200 messages of this channel)".into());
        } else {
            lines.push(format!("⚠ {} board(s) already in this channel — to change one, use `slack pinlog set <board> …` instead:", existing.len()));
            for m in existing.iter().take(5) {
                lines.push(format!("    {}  {}", pinlog_id(&channel_id, &js::to_string(js::get(Some(m), "ts"))), pinlog_first_line(&js::to_string(js::get(Some(m), "text")))));
            }
        }
        lines.push("--- State (the top-level message) ------------".into());
        lines.extend(indented(&head));
        if let Some(log) = a.log.as_deref().filter(|l| !l.is_empty()) {
            lines.push("--- Reason (first thread reply — notifies) ---".into());
            lines.extend(indented(log));
        }
        lines.push("---------------------------------------------".into());
        let clock = gate::clock_line(cfg, quiet::now_ms(), None)?;
        gate::require_code(a.code.as_ref().map(|c| c.text.as_str()), &code, &lines, clock.as_deref());
    }

    let attr = Attr::new(cfg, "send", me.as_ref(), a.as_bot);
    let quiet = quiet_warning(cfg, now, "this new top-level post notified everyone who follows the channel")?;
    out::commit_write("chat.postMessage");
    let head_ts = match post_plain(api, token, &channel_id, &head, None, attr.metadata(), cookie) {
        Ok(t) => t,
        Err(e) => {
            if write_rejected(&e) {
                out::err(&format!("✗ HEAD was NOT posted: {}", friendly(&e)));
            } else {
                out::err(&format!(
                    "⚠ UNKNOWN whether the HEAD was posted: {}\n  Check before retrying, or you will have two boards:  slack pinlog ls {}{bot}",
                    friendly(&e),
                    sh_quote(&a.target)
                ));
            }
            out::exit(1)
        }
    };
    if !js::truthy(Some(&head_ts)) {
        out::err("✗ Slack accepted the post but returned no ts — check the channel before retrying, it may have landed.");
        out::exit(1);
    }
    let head_ts_s = js::to_string(Some(&head_ts));
    attr.record(cfg, &channel_id, &a.target, &head_ts_s, &head);
    let id = pinlog_id(&channel_id, &head_ts_s);
    out::out(&format!("✓ Posted HEAD: {id}"));
    if let Some(q) = &quiet {
        out::err(q);
    }

    match api.post(token, "pins.add", &json!({ "channel": channel_id, "timestamp": head_ts }), cookie) {
        Ok(_) => out::out("✓ Pinned"),
        Err(e) => {
            let why = if e.message().contains("missing_scope") {
                format!("the {} token lacks the pins:write scope", if a.as_bot { "bot" } else { "user" })
            } else {
                friendly(&e)
            };
            out::err(&format!("⚠ NOT pinned: {why}."));
            out::err(&format!("  The board works unpinned; pin it later with:  slack pinlog pin {id}{bot}"));
        }
    }

    if let Some(log) = a.log.as_deref().filter(|l| !l.is_empty()) {
        match post_plain(api, token, &channel_id, log, Some(&head_ts), None, cookie) {
            Ok(log_ts) => out::out(&format!("✓ Reason posted in the thread (ts: {})", js::to_string(Some(&log_ts)))),
                Err(e) => {
                let note_code = gate::safety_code(&["pinlog-log", &channel_id, &head_ts_s, log, self_user(me.as_ref())]);
                out::err(&format!(
                    "{}: {}\n  The board IS posted. Retry just the reason (check the thread first):\n    slack pinlog note {id} {}{}{bot} --code={note_code}",
                    if write_rejected(&e) { "✗ The reason was NOT posted" } else { "⚠ UNKNOWN whether the reason was posted" },
                    friendly(&e),
                    sh_quote(&escape_arg(log)),
                    if a.allow_url_adjacent { " --allow-url-adjacent" } else { "" },
                ));
                out::exit(1)
            }
        }
    }
    Ok(())
}

/// The `pinlog new` handler.
pub fn new(ready: &Ready, argv: &Argv) -> ! {
    let target_s = opt(argv, "channel").unwrap_or_default();
    let file = opt(argv, "file");
    let (state_pos, reason_pos) = (opt(argv, "state"), opt(argv, "reason"));
    let code = send::truthy_code(argv);
    if file.is_some() && state_pos.is_some() && reason_pos.is_some() {
        out::err("Error: with --file, pass only the reason after <channel> (the state comes from the file).");
        out::exit(2);
    }
    let (state, reason) = match &file {
        Some(f) => (Some(state_from_file(f)), state_pos),
        None => (state_pos.map(|s| unescape_arg(&s)), reason_pos),
    };
    let Some(state) = state else {
        out::err("Error: the state is required (positional or --file).");
        out::exit(2)
    };
    let Ok(api) = Api::new(&ready.cfg) else { send::hand_back() };
    let t = pick(&api, ready, argv);
    let a = CreateArgs {
        target: target_s,
        workspace: argv.str("workspace").map(str::to_string),
        state,
        log: reason.map(|r| unescape_arg(&r)),
        code,
        cookie: t.cookie,
        as_bot: t.as_bot,
        allow_url_adjacent: js::truthy(argv.get("allow-url-adjacent")),
    };
    match cmd_create(&api, &ready.cfg, &t.token, &a) {
        Ok(()) => out::exit(0),
        Err(Stop::HandBack) => send::hand_back(),
        Err(e) => thrown(e),
    }
}

// ─────────────────────────────── pinlog set / note ───────────────────────────────

struct UpdateArgs {
    target: String,
    state: Option<String>,
    log: String,
    log_only: bool,
    adopt: bool,
    workspace: Option<String>,
    code: Option<Code>,
    cookie: Option<String>,
    as_bot: bool,
    allow_url_adjacent: bool,
}

/// cmdPinlogUpdate: `set` (a new HEAD and its log line) and `note` (only the
/// log line).
fn cmd_update(api: &Api, cfg: &Config, token: &str, a: &UpdateArgs) -> Result<(), Stop> {
    let cookie = a.cookie.as_deref();
    if js::trim(&a.log).is_empty() {
        out::err("Error: the reason is required — one short line saying what changed. The thread log is the point of a pinlog.");
        out::exit(2);
    }
    if !a.log_only && a.state.as_deref().is_none_or(|s| js::trim(s).is_empty()) {
        out::err("Error: the new state is required (positional or --file). To post only a reason:  slack pinlog note <board> <reason>");
        out::exit(2);
    }
    guard(&a.log, a.allow_url_adjacent)?;
    if let Some(s) = &a.state {
        guard(s, a.allow_url_adjacent)?;
    }
    check_size("log line", &a.log);

    let (channel, ts, r) = resolve_pinlog_target(api, token, &a.target, cookie)?;
    // Held from the HEAD fetch through the log post (released on exit).
    let locks = cfg.home().join(".config").join("slack-cli").join("locks");
    match acquire_lock(&locks, &format!("pinlog-{channel}-{ts}")) {
        Ok(()) => {}
        Err(LockFail::Busy(holder)) => {
            out::err(&format!(
                "Error: another update of {} is running ({holder}). Re-run when it has finished — then re-read the board, it has changed.",
                pinlog_id(&channel, &ts)
            ));
            out::exit(1)
        }
        Err(LockFail::Other(m)) => return Err(Stop::Error(m)),
    }
    let head = fetch_pinlog_head(api, token, &channel, &ts, cookie)?;
    let current = gate::string(Some(&head), "text").unwrap_or("").to_string();
    if a.adopt && a.log_only {
        out::err("Error: --adopt rewrites the state with a footer — it does not apply to note.");
        out::exit(2);
    }
    if !is_pinlog_head(&current) && !a.adopt {
        out::err(&format!(
            "Error: the message at {} is not a pinlog HEAD (no \"{PINLOG_MARKER}\" footer).\n  Refusing to overwrite it — check the id. To turn this message into a board on purpose, add --adopt.",
            pinlog_id(&channel, &ts)
        ));
        out::exit(1);
    }
    let me = self_identity(api, token, cookie)?;
    let id = pinlog_id(&channel, &ts);
    let now = quiet::now_ms();
    let bot = bot_tail(a.workspace.as_deref(), a.as_bot);
    let log_only_code = gate::safety_code(&["pinlog-log", &channel, &ts, &a.log, self_user(me.as_ref())]);
    let log_only_retry = format!(
        "slack pinlog note {id} {}{}{bot} --code={log_only_code}",
        sh_quote(&escape_arg(&a.log)),
        if a.allow_url_adjacent { " --allow-url-adjacent" } else { "" }
    );
    let quiet = quiet_warning(cfg, now, "the log reply notified everyone following this thread — hold non-urgent updates until 08:00")?;

    if a.log_only {
        if !confirms(a.code.as_ref(), &log_only_code) {
            let dest = gate::dest_label(api, token, &channel, &r, cookie);
            let mut lines = vec![
                "--- Pinlog log reply (HEAD unchanged) --------".to_string(),
                gate::from_line(me.as_ref(), a.as_bot, None),
                format!("  → {dest}, thread of {id}"),
            ];
            lines.extend(indented(&a.log));
            lines.push("---------------------------------------------".into());
            let clock = gate::clock_line(cfg, quiet::now_ms(), None)?;
            gate::require_code(a.code.as_ref().map(|c| c.text.as_str()), &log_only_code, &lines, clock.as_deref());
        }
    } else {
        let state = a.state.as_deref().unwrap_or("");
        // Read back after the edit, normalised (NFC): only where bun's is sure.
        let new_head = head_at(state, now)?;
        check_size("new HEAD (state + footer)", &new_head);
        let adopting = !is_pinlog_head(&current);
        let code = gate::safety_code(&["pinlog-update", &channel, &ts, &current, state, &a.log, self_user(me.as_ref())]);
        if !confirms(a.code.as_ref(), &code) {
            let dest = gate::dest_label(api, token, &channel, &r, cookie);
            let unchanged = js::trim(&strip_pinlog_footer(&current)) == js::trim(&strip_pinlog_footer(state));
            let mut lines = vec![
                "--- Updating pinlog --------------------------".to_string(),
                gate::from_line(me.as_ref(), a.as_bot, None),
                format!("  → {dest}, {id}"),
                "--- Current HEAD -----------------------------".into(),
            ];
            lines.extend(indented(&current));
            lines.push("--- New HEAD (edited in place — silent) ------".into());
            lines.extend(indented(&new_head));
            lines.push("--- Log reply (in the thread — notifies) -----".into());
            lines.extend(indented(&a.log));
            lines.push("---------------------------------------------".into());
            if unchanged {
                lines.push("⚠ The state text is unchanged — only the footer time moves. Replies are for real changes.".into());
            }
            if adopting {
                lines.push("⚠ Adopting: this message has no pinlog footer yet — it becomes a board now.".into());
            }
            let clock = gate::clock_line(cfg, quiet::now_ms(), None)?;
            gate::require_code(a.code.as_ref().map(|c| c.text.as_str()), &code, &lines, clock.as_deref());
        }

        let attr = Attr::new(cfg, "edit", me.as_ref(), a.as_bot);
        let mut body = Map::new();
        body.insert("channel".into(), Value::from(channel.clone()));
        body.insert("ts".into(), Value::from(ts.clone()));
        body.insert("text".into(), Value::from(new_head.clone()));
        out::commit_write("chat.update");
        match send::post_with_metadata(api, token, "chat.update", body, attr.metadata(), cookie) {
            Ok(_) => {}
                Err(e) => {
                let hint = if e.message().contains("cant_update_message") {
                    format!("\n  Only the HEAD's author can edit it{}.", if a.as_bot { "" } else { " — if the bot created this board, add --as-bot" })
                } else {
                    String::new()
                };
                let what = if write_rejected(&e) {
                    format!("✗ HEAD was NOT updated: {}{hint}", friendly(&e))
                } else {
                    format!("⚠ UNKNOWN whether the HEAD was updated: {}\n  Check it first:  slack pinlog get {id}{bot}", friendly(&e))
                };
                out::err(&format!("{what}\n  The log reply was NOT posted (a log line for a change the board may not show would be a lie)."));
                out::exit(1)
            }
        }
        attr.record(cfg, &channel, &a.target, &ts, &new_head);
        // Read it back: Slack rewrites what it stores, so compare normalised.
        let stored = match api.get(token, "conversations.replies", &[("channel", &channel), ("ts", &ts), ("limit", "1")], cookie) {
            // The line-break repair runs inside replies(): what it throws is
            // the read-back's failure.
            Ok(mut resp) => match newlines::repair_messages(&mut resp) {
                Err(e) => {
                    out::err(&format!("⚠ HEAD updated, but it could not be read back to check: {}", gate::friendly_slack_error(&e.text())));
                    None
                }
                Ok(()) => {
                    let found = js::array(js::get(Some(&resp), "messages")).iter().find(|m| js::get(Some(*m), "ts") == Some(&Value::String(ts.clone()))).cloned();
                    if found.is_none() {
                        out::err("⚠ HEAD updated, but the read-back did not return it, so it was not checked");
                    }
                    found
                }
            },
                Err(e) => {
                out::err(&format!("⚠ HEAD updated, but it could not be read back to check: {}", friendly(&e)));
                None
            }
        };
        if let Some(s) = &stored {
            if !readback::stored_as_sent(&new_head, s) {
                let names = readback::emoji_map(s.get("blocks"));
                let diff = readback::first_difference(&readback::norm_text(&new_head, &names), &readback::norm_text(gate::string(Some(s), "text").unwrap_or(""), &names));
                out::err(&format!("✗ HEAD was edited, but Slack does not show what was sent ({diff}).\n  The log reply was NOT posted. Check it:  slack pinlog get {id}{bot}"));
                out::exit(3);
            }
        }
        out::out(&format!("✓ HEAD updated{}: {id}", if stored.is_some() { " (read back: matches)" } else { "" }));
    }

    let attr = Attr::new(cfg, "send", me.as_ref(), a.as_bot);
    out::commit_write("chat.postMessage");
    let log_ts = match post_plain(api, token, &channel, &a.log, Some(&Value::String(ts.clone())), attr.metadata(), cookie) {
        Ok(t) => t,
        Err(e) => {
            let rejected = write_rejected(&e);
            let mut msg = if rejected {
                format!("✗ Log reply was NOT posted: {}\n", friendly(&e))
            } else {
                format!("⚠ UNKNOWN whether the log reply was posted: {}\n", friendly(&e))
            };
            if !a.log_only {
                msg.push_str(&format!("  The HEAD IS updated — only the log line {} missing.\n", if rejected { "is" } else { "may be" }));
            }
            if !rejected {
                msg.push_str(&format!("  Check the thread first (retrying a reply that landed notifies everyone twice):  slack pinlog get {id}{bot}\n"));
            }
            msg.push_str(&format!("  Retry just the log line{}:\n    {log_only_retry}", if rejected { "" } else { " (only if it is not there)" }));
            out::err(&msg);
            out::exit(1)
        }
    };
    let log_ts = js::to_string(Some(&log_ts));
    attr.record(cfg, &channel, &a.target, &log_ts, &a.log);
    out::out(&format!("✓ Logged (ts: {log_ts})"));
    if let Some(q) = &quiet {
        out::err(q);
    }
    Ok(())
}

fn run_update(ready: &Ready, argv: &Argv, a: UpdateArgs) -> ! {
    let Ok(api) = Api::new(&ready.cfg) else { send::hand_back() };
    let t = pick(&api, ready, argv);
    let a = UpdateArgs { cookie: t.cookie, as_bot: t.as_bot, ..a };
    match cmd_update(&api, &ready.cfg, &t.token, &a) {
        Ok(()) => out::exit(0),
        Err(Stop::HandBack) => send::hand_back(),
        Err(e) => thrown(e),
    }
}

/// The `pinlog set` handler.
pub fn set(ready: &Ready, argv: &Argv) -> ! {
    let target_s = opt(argv, "board").unwrap_or_default();
    let file = opt(argv, "file");
    let (state_pos, reason_pos) = (opt(argv, "state"), opt(argv, "reason"));
    let code = send::truthy_code(argv);
    if file.is_some() && state_pos.is_some() && reason_pos.is_some() {
        out::err("Error: with --file, pass only the reason after <board> (the state comes from the file).");
        out::exit(2);
    }
    let (state, reason) = match &file {
        Some(f) => (Some(state_from_file(f)), state_pos),
        None => (state_pos.map(|s| unescape_arg(&s)), reason_pos),
    };
    let (Some(state), Some(reason)) = (state, reason) else {
        out::err("Error: `pinlog set` needs the whole new state AND the reason:  slack pinlog set <board> '<state>' '<reason>'\n  Only a reason, state unchanged:  slack pinlog note <board> '<reason>'");
        out::exit(2)
    };
    let a = UpdateArgs {
        target: target_s,
        state: Some(state),
        log: unescape_arg(&reason),
        log_only: false,
        adopt: js::truthy(argv.get("adopt")),
        workspace: argv.str("workspace").map(str::to_string),
        code,
        cookie: None,
        as_bot: false,
        allow_url_adjacent: js::truthy(argv.get("allow-url-adjacent")),
    };
    run_update(ready, argv, a)
}

/// The `pinlog note` handler.
pub fn note(ready: &Ready, argv: &Argv) -> ! {
    let (target_s, reason) = (opt(argv, "board").unwrap_or_default(), opt(argv, "reason").unwrap_or_default());
    let code = send::truthy_code(argv);
    let a = UpdateArgs {
        target: target_s,
        state: None,
        log: unescape_arg(&reason),
        log_only: true,
        adopt: false,
        workspace: argv.str("workspace").map(str::to_string),
        code,
        cookie: None,
        as_bot: false,
        allow_url_adjacent: js::truthy(argv.get("allow-url-adjacent")),
    };
    run_update(ready, argv, a)
}

// ─────────────────────────────── pinlog get / ls / pin ───────────────────────────────

/// What bun throws when stripTerminalControls is given a name that is not
/// a string (`s.replace(…)`).
const STRIP_NOT_A_STRING: &str = "s.replace is not a function. (In 's.replace(/\\x1b\\[[0-9;:?]*[ -/]*[@-~]/g, \"\")', 's.replace' is undefined)";

/// pinlogAuthor's name for a user id (ts/slack.ts userName); `Err` where
/// the name it finds is not a string, which stripTerminalControls throws on.
fn author_name(api: &Api, token: &str, user_id: &str, cookie: Option<&str>) -> Result<String, Stop> {
    let resp = match api.get(token, "users.info", &[("user", user_id)], cookie) {
        Ok(r) => r,
        Err(Fail::HandBack) => return Err(Stop::HandBack),
        Err(_) => return Ok(user_id.to_string()),
    };
    let user = js::get(Some(&resp), "user");
    // `display && display.length > 0`.
    match js::get(js::get(user, "profile"), "display_name") {
        Some(Value::String(d)) if !d.is_empty() => return Ok(d.clone()),
        Some(Value::Array(a)) if !a.is_empty() => return Err(Stop::Error(STRIP_NOT_A_STRING.into())),
        Some(Value::Object(o)) if js::to_number(o.get("length")) > 0.0 => return Err(Stop::Error(STRIP_NOT_A_STRING.into())),
        _ => {}
    }
    match js::coalesce(js::coalesce(js::get(user, "real_name"), js::get(user, "name")), None) {
        None => Ok(user_id.to_string()),
        Some(Value::String(s)) => Ok(s.clone()),
        Some(_) => Err(Stop::Error(STRIP_NOT_A_STRING.into())),
    }
}

/// cmdPinlogShow: the HEAD and its log, each entry printed once its author
/// is known; an entry the TypeScript throws on (no ts, an author that is not
/// a string) ends the command there, with bun's message.
fn cmd_show(api: &Api, token: &str, target_s: &str, cookie: Option<&str>, json: bool) -> Result<(), Stop> {
    let (channel, ts, _) = resolve_pinlog_target(api, token, target_s, cookie)?;
    let mut msgs: Vec<Value> = Vec::new();
    let mut cursor: Option<String> = None;
    let mut pages = 0;
    loop {
        let mut params = vec![("channel", channel.as_str()), ("ts", ts.as_str()), ("limit", "200")];
        if let Some(c) = &cursor {
            params.push(("cursor", c));
        }
        let page = api.get(token, "conversations.replies", &params, cookie)?;
        for m in js::array(js::get(Some(&page), "messages")) {
            let m = if m.is_object() { m.clone() } else { Value::Object(Map::new()) };
            let mts = js::to_string(js::get(Some(&m), "ts"));
            if mts == ts && msgs.iter().any(|x| js::to_string(js::get(Some(x), "ts")) == ts) {
                continue;
            }
            msgs.push(m);
        }
        cursor = match js::get(js::get(Some(&page), "response_metadata").filter(|v| v.is_object()), "next_cursor") {
            Some(Value::String(c)) if !c.is_empty() => Some(c.clone()),
            _ => None,
        };
        pages += 1;
        if cursor.is_none() || pages >= 50 {
            break;
        }
    }
    let complete = cursor.is_none();
    let Some(head) = msgs.iter().find(|m| js::to_string(js::get(Some(m), "ts")) == ts) else {
        out::err(&format!("Error: no message at ts={ts} in {channel}."));
        out::exit(1)
    };
    let text = gate::string(Some(head), "text").unwrap_or("").to_string();
    let log: Vec<&Value> = msgs.iter().filter(|m| js::to_string(js::get(Some(m), "ts")) != ts).collect();
    let id = pinlog_id(&channel, &ts);
    if json {
        let entries: Vec<Value> = log
            .iter()
            .map(|m| {
                json!({
                    "ts": js::to_string(js::get(Some(m), "ts")),
                    "user": js::coalesce(js::get(Some(m), "user"), None).cloned().unwrap_or(Value::Null),
                    "text": gate::string(Some(m), "text").unwrap_or(""),
                })
            })
            .collect();
        let updated = head_updated_at(&text).map_or(Value::Null, Value::String);
        out::out(&js::stringify(&json!({ "id": id, "isPinlog": is_pinlog_head(&text), "updated": updated, "complete": complete, "head": text, "log": entries })));
        return Ok(());
    }
    if !is_pinlog_head(&text) {
        out::err(&format!("⚠ {id} has no \"{PINLOG_MARKER}\" footer — showing it anyway, but it is not a pinlog HEAD."));
    }
    out::out(&format!("=== HEAD {id} ==="));
    for l in slack_unescape(&text).split('\n') {
        out::out(&gate::strip_terminal_controls(l));
    }
    out::out(&format!("=== log ({}{}) ===", log.len(), if complete { "" } else { " — INCOMPLETE: the newest entries are not shown" }));
    let mut authors: HashMap<String, String> = HashMap::new();
    for m in &log {
        let author = match js::get(Some(m), "user") {
            Some(Value::String(u)) => match authors.get(u) {
                Some(n) => n.clone(),
                None => {
                    let n = author_name(api, token, u, cookie)?;
                    authors.insert(u.clone(), n.clone());
                    n
                }
            },
            _ => match (gate::string(js::get(Some(m), "bot_profile").filter(|p| p.is_object()), "name"), gate::string(Some(m), "username")) {
                (Some(n), _) => n.to_string(),
                (None, Some(u)) => u.to_string(),
                _ => "bot".into(),
            },
        };
        let author = gate::strip_terminal_controls(&author);
        let body = gate::string(Some(m), "text").unwrap_or("");
        let lines: Vec<String> = slack_unescape(body).split('\n').map(gate::strip_terminal_controls).collect();
        let stamp = ts_jst(&js::to_string(js::get(Some(m), "ts"))).map_err(Stop::Error)?;
        out::out(&format!("{stamp}  @{author}: {}", lines[0]));
        for l in &lines[1..] {
            out::out(&format!("    {l}"));
        }
    }
    Ok(())
}

/// The `pinlog get` (`show`) handler.
pub fn get(ready: &Ready, argv: &Argv) -> ! {
    let board = opt(argv, "board").unwrap_or_default();
    let Ok(api) = Api::new(&ready.cfg) else { out::hand_back() };
    let t = pick(&api, ready, argv);
    match cmd_show(&api, &t.token, &board, t.cookie.as_deref(), js::truthy(argv.get("json"))) {
        Ok(()) => out::exit(0),
        Err(e) => thrown(e),
    }
}

/// cmdPinlogList.
fn cmd_list(api: &Api, token: &str, target_s: &str, limit: f64, cookie: Option<&str>) -> Result<Vec<String>, Stop> {
    let r = target::split_ref_ts(target_s).map_err(Stop::Error)?;
    if r.ts.as_deref().is_some_and(|t| !t.is_empty()) || parse_pinlog_id(target_s).is_some() {
        out::err(&format!("Error: `pinlog ls` takes a channel. For one board:  slack pinlog get {}", sh_quote(target_s)));
        out::exit(2);
    }
    let channel_id = resolve::resolve_channel(api, token, &r.r#ref, cookie)?;
    let (found, scanned) = pinlogs_in(api, token, &channel_id, limit, cookie)?;
    let dest = gate::dest_label(api, token, &channel_id, &r.r#ref, cookie);
    if found.is_empty() {
        let older = if scanned as f64 >= limit { format!(" (Older ones: --limit {})", js::num_to_string(limit * 2.0)) } else { String::new() };
        return Ok(vec![format!("No pinlogs in the last {scanned} messages of {dest}.{older}")]);
    }
    let mut lines = Vec::new();
    for m in &found {
        let ts = js::to_string(js::get(Some(m), "ts"));
        let text = gate::string(Some(m), "text").unwrap_or("");
        let pinned = if js::array(js::get(Some(m), "pinned_to")).iter().any(|c| c.as_str() == Some(&channel_id)) { "📌" } else { "  " };
        let replies = match js::get(Some(m), "reply_count") {
            Some(Value::Number(n)) => js::num_to_string(n.as_f64().unwrap_or(0.0)),
            _ => "0".into(),
        };
        lines.push(format!("{pinned} {}  updated {}  log {replies}", pinlog_id(&channel_id, &ts), head_updated_at(text).unwrap_or_else(|| "?".into())));
        lines.push(format!("     {}", pinlog_first_line(text)));
    }
    Ok(lines)
}

/// The `pinlog ls` (`list`) handler.
pub fn ls(ready: &Ready, argv: &Argv) -> ! {
    let (channel, limit) = (opt(argv, "channel").unwrap_or_default(), send::arg_number(argv, "limit").unwrap_or(f64::NAN));
    let Ok(api) = Api::new(&ready.cfg) else { out::hand_back() };
    let t = pick(&api, ready, argv);
    match cmd_list(&api, &t.token, &channel, limit, t.cookie.as_deref()) {
        Ok(lines) => {
            for l in &lines {
                out::out(l);
            }
            out::exit(0)
        }
        Err(e) => thrown(e),
    }
}

/// The `pinlog pin` handler (cmdPinlogPin): `already_pinned` counts as done.
pub fn pin(ready: &Ready, argv: &Argv) -> ! {
    let board = opt(argv, "board").unwrap_or_default();
    let Ok(api) = Api::new(&ready.cfg) else { out::hand_back() };
    let t = pick(&api, ready, argv);
    let cookie = t.cookie.as_deref();
    let (channel, ts, _) = resolve_pinlog_target(&api, &t.token, &board, cookie).unwrap_or_else(|e| thrown(e));
    let id = pinlog_id(&channel, &ts);
    out::commit_write("pins.add");
    match api.post(&t.token, "pins.add", &json!({ "channel": channel, "timestamp": ts }), cookie) {
        Ok(_) => out::out(&format!("✓ Pinned {id}")),
        Err(e) if e.message().contains("already_pinned") => out::out(&format!("✓ Already pinned: {id}")),
        Err(e) => {
            out::err(&format!("✗ NOT pinned: {}", friendly(&e)));
            out::exit(1)
        }
    }
    out::exit(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FOOTER: &str = "_Pinlog · 最終更新 2026-10-08 15:00 JST · 更新はスレッドに_";

    // tests/pinlog.test.ts's cases for the pure part.
    #[test]
    fn footer_and_head() {
        assert_eq!(format_jst(1_791_439_800_000.0).as_deref(), Ok("2026-10-08 15:10 JST"));
        // Midnight is 00, never 24.
        assert_eq!(format_jst(1_791_385_200_000.0).as_deref(), Ok("2026-10-08 00:00 JST"));
        assert_eq!(format_jst(f64::NAN), Err("date value is not finite in DateTimeFormat formatToParts()".to_string()));
        let head = format!("状態: 青\n\n{FOOTER}");
        assert!(is_pinlog_head(&head));
        assert!(is_pinlog_head(FOOTER));
        assert!(is_pinlog_head(&format!("x\n{}", FOOTER.trim_matches('_'))));
        assert!(is_pinlog_head(&format!("x\n\n{FOOTER} \t\n\n")));
        assert!(!is_pinlog_head(&format!("x {FOOTER}")));
        assert!(!is_pinlog_head(&format!("{FOOTER}\nmore")));
        assert!(!is_pinlog_head("Pinlog · 最終更新 is mentioned here"));
        assert_eq!(strip_pinlog_footer(&head), "状態: 青");
        assert_eq!(strip_pinlog_footer("no footer"), "no footer");
        assert_eq!(compose_head(&format!("a  \n\n{FOOTER}"), "2026-10-09 09:05 JST"), "a\n\n_Pinlog · 最終更新 2026-10-09 09:05 JST · 更新はスレッドに_");
        assert_eq!(head_updated_at(&format!("quote 2020-01-01 00:00 JST\n{FOOTER}")).as_deref(), Some("2026-10-08 15:00 JST"));
        assert_eq!(head_updated_at("none"), None);
    }

    #[test]
    fn ids_and_lock_text() {
        assert_eq!(parse_pinlog_id("C00000001:1700000000.000100"), Some(("C00000001".into(), "1700000000.000100".into())));
        assert_eq!(parse_pinlog_id("G00000001:1700000000.000100"), Some(("G00000001".into(), "1700000000.000100".into())));
        for bad in ["#gtm:1700000000.000100", "C0000001:1700000000.000100", "C00000001:1700000000.00010", "C00000001:1700000000.000100x", "c00000001:1700000000.000100", "C00000001"] {
            assert_eq!(parse_pinlog_id(bad), None, "{bad}");
        }
        assert_eq!(strip_nonce("pid=1 since=x nonce=abc123"), "pid=1 since=x");
        assert_eq!(strip_nonce("pid=1 nonce= x nonce=y z"), "pid=1 nonce= x z");
        assert_eq!(holder_pid("pid=12 since"), Some("12"));
        assert_eq!(holder_pid("pid=x"), None);
        assert_eq!(pinlog_first_line(&format!("\n  \nfirst\nsecond\n\n{FOOTER}")), "first");
        assert_eq!(slack_unescape("&amp;lt; &lt;b&gt;"), "&lt; <b>");
    }

    #[test]
    fn lock_files() {
        let dir = std::env::temp_dir().join(format!("slack-pinlog-lock-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(acquire_lock(&dir, "pinlog-C1-1.2").is_ok());
        let path = dir.join("pinlog-C1-1.2.lock");
        let held = std::fs::read_to_string(&path).unwrap();
        assert!(held.starts_with(&format!("pid={} since=", std::process::id())));
        // Our own live pid holds it.
        match acquire_lock(&dir, "pinlog-C1-1.2") {
            Err(LockFail::Busy(h)) => assert!(!h.contains("nonce=")),
            _ => panic!("expected busy"),
        }
        // A dead holder's lock is broken.
        std::fs::write(&path, "pid=999999999 since=x nonce=y\n").unwrap();
        assert!(acquire_lock(&dir, "pinlog-C1-1.2").is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
