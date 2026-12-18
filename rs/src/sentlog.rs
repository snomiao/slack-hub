//! ts/sentlog.ts's log: every message `send`/`reply` (kind send), `edit`/
//! `tick` (edit), `ask` and `poll` posted, in SQLite at $SLACK_HUB_SENT_DB or
//! ~/.config/slack-cli/sent.sqlite, owner-only. Fail-soft: a message that was
//! posted is never reported as failed because the bookkeeping failed; a
//! warning on stderr says so instead.

use crate::api::Fail;
use crate::attribution::{attribution_enabled, hub_env, Attribution};
use crate::config::{Config, HandBack};
use crate::{js, out, settings};
use rusqlite::{params, Connection};
use std::path::PathBuf;

/// SENT_LOG_UNAVAILABLE: what the TypeScript says when the log cannot be
/// opened at all.
pub const SENT_LOG_UNAVAILABLE: &str = "cannot open the sent log: this runtime has no SQLite (needs bun, or node >= 22.5 for node:sqlite)";

/// The table, byte for byte as the TypeScript creates it (SQLite keeps the
/// statement's text in sqlite_master).
const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS sent (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  kind TEXT NOT NULL,
  team TEXT,
  channel TEXT NOT NULL,
  target TEXT,
  ts TEXT NOT NULL,
  thread_ts TEXT,
  permalink TEXT,
  text TEXT NOT NULL,
  sent_at INTEGER NOT NULL,
  pid INTEGER NOT NULL,
  agent_pid INTEGER,
  host TEXT,
  cwd TEXT NOT NULL,
  git_branch TEXT,
  cli TEXT,
  session_id TEXT,
  as_bot INTEGER NOT NULL DEFAULT 0,
  collected_at INTEGER,
  answer TEXT,
  answer_exit INTEGER,
  delivered_at INTEGER,
  delivered_answer TEXT,
  delivered_cursor TEXT,
  pushed_at INTEGER,
  pushed_answer TEXT,
  identity TEXT
);
CREATE INDEX IF NOT EXISTS sent_msg ON sent(channel, ts);
CREATE INDEX IF NOT EXISTS sent_at ON sent(sent_at);
";

/// Columns added after the table first shipped.
const LATER_COLUMNS: [&str; 5] = ["delivered_answer TEXT", "delivered_cursor TEXT", "pushed_at INTEGER", "pushed_answer TEXT", "identity TEXT"];

/// sentDbPath.
pub fn sent_db_path(cfg: &Config) -> PathBuf {
    match hub_env(cfg, "SENT_DB").filter(|p| !p.is_empty()) {
        Some(p) => PathBuf::from(p),
        None => cfg.home().join(".config").join("slack-cli").join("sent.sqlite"),
    }
}

/// openSentLog: the directory made, the file opened (created), chmod 600,
/// the schema and the later columns; `None` when it cannot be used.
pub fn open_sent_log(cfg: &Config) -> Option<Connection> {
    let path = sent_db_path(cfg);
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let db = Connection::open(&path).ok()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    }
    db.execute_batch(SCHEMA).ok()?;
    for col in LATER_COLUMNS {
        let _ = db.execute_batch(&format!("ALTER TABLE sent ADD COLUMN {col}"));
    }
    Some(db)
}

/// One row to record (RecordSent).
pub struct RecordSent<'a> {
    pub kind: &'a str,
    pub team: Option<&'a str>,
    pub channel: &'a str,
    pub target: Option<&'a str>,
    pub ts: &'a str,
    pub thread_ts: Option<&'a str>,
    pub permalink: Option<&'a str>,
    pub text: &'a str,
    pub as_bot: bool,
    pub attribution: &'a Attribution,
}

fn now_ms() -> i64 {
    crate::quiet::now_ms()
}

/// recordSent: append the row; never fails, warns on stderr instead.
pub fn record_sent(cfg: &Config, r: &RecordSent) -> bool {
    if !attribution_enabled(cfg) {
        return false;
    }
    let Some(db) = open_sent_log(cfg) else {
        out::err(&format!("  (could not record to the sent log: {SENT_LOG_UNAVAILABLE} — {})", sent_db_path(cfg).to_string_lossy()));
        return false;
    };
    let a = r.attribution;
    // A JavaScript number: an integer is bound as one, anything else as a double.
    let agent_pid: Option<rusqlite::types::Value> = a.agent_pid.map(|n| {
        if n.fract() == 0.0 && n.abs() < 9_007_199_254_740_992.0 {
            rusqlite::types::Value::Integer(n as i64)
        } else {
            rusqlite::types::Value::Real(n)
        }
    });
    let identity = hub_env(cfg, "IDENTITY").filter(|s| !s.is_empty());
    let host = Some(a.host.as_str()).filter(|h| !h.is_empty());
    let res = db.execute(
        "INSERT INTO sent (kind, team, channel, target, ts, thread_ts, permalink, text, sent_at, pid, agent_pid, host, cwd, git_branch, cli, session_id, as_bot, identity)
       VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        params![
            r.kind,
            r.team,
            r.channel,
            r.target,
            r.ts,
            r.thread_ts,
            r.permalink,
            r.text,
            now_ms(),
            a.pid,
            agent_pid,
            host,
            a.cwd,
            a.git_branch,
            a.cli,
            a.session_id,
            i64::from(r.as_bot),
            identity,
        ],
    );
    match res {
        Ok(_) => true,
        Err(e) => {
            out::err(&format!("  (could not record to the sent log: {})", sqlite_message(&e)));
            false
        }
    }
}

/// An SQLite error as bun:sqlite's Error message has it: SQLite's own text.
fn sqlite_message(e: &rusqlite::Error) -> String {
    match e {
        rusqlite::Error::SqliteFailure(err, Some(msg)) => {
            let _ = err;
            msg.clone()
        }
        rusqlite::Error::SqliteFailure(err, None) => err.to_string(),
        e => e.to_string(),
    }
}

/// updateLog: one bookkeeping UPDATE against a log that exists; it never
/// creates the file and never fails.
fn update_log(cfg: &Config, sql: &str, params: &[&dyn rusqlite::ToSql]) {
    if !attribution_enabled(cfg) || !sent_db_path(cfg).exists() {
        return;
    }
    let Some(db) = open_sent_log(cfg) else { return };
    let _ = db.execute(sql, params);
}

/// markAskCollected: the caller of `--wait`/`--waitFor` got the decision.
pub fn mark_ask_collected(cfg: &Config, channel: &str, ts: &str, answer: &str, cursor: &str) {
    let now = now_ms();
    update_log(
        cfg,
        "UPDATE sent SET collected_at = COALESCE(collected_at, ?), answer = ?, answer_exit = 0,
       delivered_at = ?, delivered_answer = ?, delivered_cursor = ?
     WHERE kind = 'ask' AND channel = ? AND ts = ?",
        params![now, answer, now, answer, cursor, channel, ts],
    );
}

/// markAskDelivered: the caller got a free-text reply (not a decision).
pub fn mark_ask_delivered(cfg: &Config, channel: &str, ts: &str, answer: &str, cursor: &str) {
    update_log(
        cfg,
        "UPDATE sent SET delivered_at = ?, delivered_answer = ?, delivered_cursor = ?
     WHERE kind = 'ask' AND channel = ? AND ts = ? AND collected_at IS NULL",
        params![now_ms(), answer, cursor, channel, ts],
    );
}

/// markAskPushed: `ask --pending --push` told the asking agent this answer.
pub fn mark_ask_pushed(cfg: &Config, channel: &str, ts: &str, answer: &str) {
    update_log(cfg, "UPDATE sent SET pushed_at = ?, pushed_answer = ? WHERE kind = 'ask' AND channel = ? AND ts = ?", params![now_ms(), answer, channel, ts]);
}

/// markAskIdentity: which `slack @<who>` can read an ask logged before
/// identities were recorded.
pub fn mark_ask_identity(cfg: &Config, channel: &str, ts: &str, identity: &str) {
    update_log(cfg, "UPDATE sent SET identity = ? WHERE kind = 'ask' AND channel = ? AND ts = ?", params![identity, channel, ts]);
}

/// markAskSettled: a push pass found the question settled in Slack (✅
/// stamped elsewhere, or voided).
pub fn mark_ask_settled(cfg: &Config, channel: &str, ts: &str, exit: i32) {
    update_log(
        cfg,
        "UPDATE sent SET collected_at = COALESCE(collected_at, ?), answer_exit = ? WHERE kind = 'ask' AND channel = ? AND ts = ?",
        params![now_ms(), exit, channel, ts],
    );
}

/// sentDbPath as the TypeScript prints it: SLACK_HUB_SENT_DB as given, else
/// `path.join(HOME || os.homedir(), ".config", "slack-cli", "sent.sqlite")`.
/// Never `Err` (the home directory is a string as JavaScript has it).
pub fn sent_db_path_text(cfg: &Config) -> Result<String, HandBack> {
    match hub_env(cfg, "SENT_DB").filter(|p| !p.is_empty()) {
        Some(p) => Ok(p.to_string()),
        None => Ok(settings::join(&cfg.home().to_string_lossy(), ".config/slack-cli/sent.sqlite")),
    }
}

/// SentRow: one logged message as bun:sqlite reads it (a column's value as
/// its storage class gives it). A value of a class the TypeScript never
/// writes there is taken as JavaScript would coerce it where it is used:
/// text not in UTF-8 with U+FFFD, a number in a text column as `String(n)`,
/// text in a number column as `Number(s)`, a blob as `String(bytes)` (its
/// bytes joined by `,`), an integer past 2^53 rounded, a column the table
/// lacks as null (and a required one as "" or NaN).
#[derive(Clone, Debug, PartialEq)]
pub struct SentRow {
    pub id: f64,
    pub kind: String,
    pub team: Option<String>,
    pub channel: String,
    pub target: Option<String>,
    pub ts: String,
    pub thread_ts: Option<String>,
    pub permalink: Option<String>,
    pub text: String,
    pub sent_at: f64,
    pub pid: f64,
    pub agent_pid: Option<f64>,
    pub host: Option<String>,
    pub cwd: String,
    pub git_branch: Option<String>,
    pub cli: Option<String>,
    pub session_id: Option<String>,
    pub as_bot: f64,
    pub collected_at: Option<f64>,
    pub answer: Option<String>,
    pub answer_exit: Option<f64>,
    pub delivered_at: Option<f64>,
    pub delivered_answer: Option<String>,
    pub delivered_cursor: Option<String>,
    pub pushed_at: Option<f64>,
    pub pushed_answer: Option<String>,
    pub identity: Option<String>,
}

impl SentRow {
    /// `row.agent_pid ?? row.pid`: the agent that asked.
    pub fn asker(&self) -> f64 {
        self.agent_pid.unwrap_or(self.pid)
    }

    fn read(row: &rusqlite::Row) -> Result<SentRow, std::convert::Infallible> {
        use rusqlite::types::ValueRef;
        let value = |name: &str| row.get_ref(name).unwrap_or(ValueRef::Null);
        let blob = |b: &[u8]| b.iter().map(u8::to_string).collect::<Vec<_>>().join(",");
        let text = |name: &str| -> Result<Option<String>, std::convert::Infallible> {
            Ok(match value(name) {
                ValueRef::Null => None,
                ValueRef::Text(b) => Some(String::from_utf8_lossy(b).into_owned()),
                ValueRef::Integer(i) => Some(js::num_to_string(i as f64)),
                ValueRef::Real(f) => Some(js::num_to_string(f)),
                ValueRef::Blob(b) => Some(blob(b)),
            })
        };
        let number = |name: &str| -> Result<Option<f64>, std::convert::Infallible> {
            Ok(match value(name) {
                ValueRef::Null => None,
                ValueRef::Integer(i) => Some(i as f64),
                ValueRef::Real(f) => Some(f),
                ValueRef::Text(b) => Some(js::string_to_number(&String::from_utf8_lossy(b))),
                ValueRef::Blob(b) => Some(js::string_to_number(&blob(b))),
            })
        };
        let need = |v: Option<String>| -> Result<String, std::convert::Infallible> { Ok(v.unwrap_or_default()) };
        let need_n = |v: Option<f64>| -> Result<f64, std::convert::Infallible> { Ok(v.unwrap_or(f64::NAN)) };
        Ok(SentRow {
            id: need_n(number("id")?)?,
            kind: need(text("kind")?)?,
            team: text("team")?,
            channel: need(text("channel")?)?,
            target: text("target")?,
            ts: need(text("ts")?)?,
            thread_ts: text("thread_ts")?,
            permalink: text("permalink")?,
            text: need(text("text")?)?,
            sent_at: need_n(number("sent_at")?)?,
            pid: need_n(number("pid")?)?,
            agent_pid: number("agent_pid")?,
            host: text("host")?,
            cwd: need(text("cwd")?)?,
            git_branch: text("git_branch")?,
            cli: text("cli")?,
            session_id: text("session_id")?,
            as_bot: need_n(number("as_bot")?)?,
            collected_at: number("collected_at")?,
            answer: text("answer")?,
            answer_exit: number("answer_exit")?,
            delivered_at: number("delivered_at")?,
            delivered_answer: text("delivered_answer")?,
            delivered_cursor: text("delivered_cursor")?,
            pushed_at: number("pushed_at")?,
            pushed_answer: text("pushed_answer")?,
            identity: text("identity")?,
        })
    }
}

/// A JavaScript number bound as bun:sqlite binds it: an integer as one, any
/// other value as a double.
fn js_number(n: f64) -> rusqlite::types::Value {
    if n.fract() == 0.0 && n.abs() < 9_007_199_254_740_992.0 {
        rusqlite::types::Value::Integer(n as i64)
    } else {
        rusqlite::types::Value::Real(n)
    }
}

/// Every row a query gives; a failing query (a table without the columns it
/// names) is SQLite's message, which bun:sqlite throws.
fn rows(db: &Connection, sql: &str, params: &[&dyn rusqlite::ToSql]) -> Result<Vec<SentRow>, String> {
    let message = |e: rusqlite::Error| match e {
        rusqlite::Error::SqliteFailure(_, Some(m)) => m,
        rusqlite::Error::SqliteFailure(f, None) => rusqlite::ffi::code_to_str(f.extended_code).to_string(),
        e => e.to_string(),
    };
    let mut stmt = db.prepare(sql).map_err(message)?;
    let mut q = stmt.query(params).map_err(message)?;
    let mut out = Vec::new();
    while let Some(r) = q.next().map_err(message)? {
        let Ok(row) = SentRow::read(r);
        out.push(row);
    }
    Ok(out)
}

/// What `ask --ls` asks of querySent: one kind, optionally one channel (the
/// id or the target as typed), newest first, at most `limit`.
pub struct SentQuery<'a> {
    pub kind: &'a str,
    pub channel: Option<&'a str>,
    pub limit: f64,
}

/// querySent: newest first; `Ok(None)` when the log cannot be opened. A
/// limit SQLite refuses (bound as a double that is not a whole number in
/// range) is the Error bun:sqlite throws.
pub fn query_sent(cfg: &Config, q: &SentQuery) -> Result<Option<Vec<SentRow>>, Fail> {
    let Some(db) = open_sent_log(cfg) else { return Ok(None) };
    if !q.limit.is_finite() || q.limit.fract() != 0.0 || q.limit.abs() >= 9_223_372_036_854_775_808.0 {
        return Err(Fail::Error("datatype mismatch".into()));
    }
    let limit = q.limit as i64;
    let found = (|| -> Result<Vec<SentRow>, String> {
        Ok(match q.channel {
        Some(ch) => rows(
            &db,
            "SELECT * FROM sent WHERE (channel = ? OR target = ?) AND kind = ? ORDER BY sent_at DESC, id DESC LIMIT ?",
            params![ch, ch, q.kind, limit],
        )?,
        None => rows(&db, "SELECT * FROM sent WHERE kind = ? ORDER BY sent_at DESC, id DESC LIMIT ?", params![q.kind, limit])?,
        })
    })()
    .map_err(Fail::Error)?;
    Ok(Some(found))
}

/// uncollectedAsks: logged asks nobody has collected, oldest first. No log
/// file is no rows (it is not created); `Ok(None)` when it cannot be opened,
/// or (Rust-only: the JavaScript throws SQLite's error) cannot be queried.
/// Never `Err`.
pub fn uncollected_asks(cfg: &Config, since_ms: f64) -> Result<Option<Vec<SentRow>>, HandBack> {
    if !sent_db_path(cfg).exists() {
        return Ok(Some(Vec::new()));
    }
    let Some(db) = open_sent_log(cfg) else { return Ok(None) };
    let found = rows(
        &db,
        "SELECT * FROM sent WHERE kind = 'ask' AND collected_at IS NULL AND sent_at >= ? ORDER BY sent_at ASC, id ASC",
        params![js_number(since_ms)],
    );
    Ok(found.ok())
}

/// Days from 1970-01-01 to `y`-`m`-`d` (proleptic Gregorian).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// A wall-clock time in the local zone (bun's, where this binary's clock
/// answers for it: `tz::check_local_clock`) as epoch ms; 1970-2099 only.
fn local_ms(cfg: &Config, year: i64, wall: i64) -> Result<f64, HandBack> {
    crate::tz::check_local_clock(cfg)?;
    if !(1970..=2099).contains(&year) {
        return Err(HandBack);
    }
    crate::tz::local_wall_ms(wall)
}

/// `Date.parse(s)` for the ISO shapes JavaScriptCore's ES5 parser takes
/// (measured under bun 1.4.0): `YYYY`, `YYYY-MM`, `YYYY-MM-DD` (UTC), or a
/// date with `THH:mm`, `:ss` and 1-3 digits of `.sss`, then `Z` or
/// `±HH:mm`/`±HHmm`, or nothing for local time. Its checks are kept: a day
/// up to 31 in any month (the 31st of February is the 3rd of March), hour
/// 24 only on the hour. `Ok(None)` is NaN; any other string is handed back
/// (bun's fallback parser reads many more).
pub fn date_parse(cfg: &Config, s: &str) -> Result<Option<f64>, HandBack> {
    let b = s.as_bytes();
    let digits = |from: usize, n: usize| -> Option<i64> {
        let part = b.get(from..from + n)?;
        part.iter().all(u8::is_ascii_digit).then(|| part.iter().fold(0, |acc, d| acc * 10 + i64::from(d - b'0')))
    };
    let year = digits(0, 4).ok_or(HandBack)?;
    let mut at = 4;
    let mut month = 1;
    let mut day = 1;
    if b.get(at) == Some(&b'-') {
        month = digits(at + 1, 2).ok_or(HandBack)?;
        at += 3;
        if b.get(at) == Some(&b'-') {
            day = digits(at + 1, 2).ok_or(HandBack)?;
            at += 3;
        }
    }
    let (mut hour, mut minute, mut second, mut ms) = (0, 0, 0, 0);
    let mut fraction_zero = true;
    let mut offset_min: Option<i64> = Some(0);
    if matches!(b.get(at), Some(b'T' | b't')) {
        hour = digits(at + 1, 2).ok_or(HandBack)?;
        if b.get(at + 3) != Some(&b':') {
            return Err(HandBack);
        }
        minute = digits(at + 4, 2).ok_or(HandBack)?;
        at += 6;
        if b.get(at) == Some(&b':') {
            second = digits(at + 1, 2).ok_or(HandBack)?;
            at += 3;
            if b.get(at) == Some(&b'.') {
                let n = b[at + 1..].iter().take_while(|c| c.is_ascii_digit()).count();
                if !(1..=3).contains(&n) {
                    return Err(HandBack);
                }
                let frac = &s[at + 1..at + 1 + n];
                fraction_zero = frac.bytes().all(|c| c == b'0');
                ms = format!("{frac:0<3}").parse::<i64>().map_err(|_| HandBack)?;
                at += 1 + n;
            }
        }
        offset_min = match b.get(at) {
            None => None,
            Some(b'Z' | b'z') => {
                at += 1;
                Some(0)
            }
            Some(&sign @ (b'+' | b'-')) => {
                let hh = digits(at + 1, 2).ok_or(HandBack)?;
                let (mm, len) = if b.get(at + 3) == Some(&b':') { (digits(at + 4, 2).ok_or(HandBack)?, 6) } else { (digits(at + 3, 2).ok_or(HandBack)?, 5) };
                at += len;
                if hh > 23 || mm > 59 {
                    return Ok(None);
                }
                Some(if sign == b'-' { -(hh * 60 + mm) } else { hh * 60 + mm })
            }
            Some(_) => return Err(HandBack),
        };
    }
    if at != b.len() {
        return Err(HandBack);
    }
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 24 || minute > 59 || second > 59 {
        return Ok(None);
    }
    if hour == 24 && (minute != 0 || second != 0 || !fraction_zero) {
        return Ok(None);
    }
    let days = days_from_civil(year, month, 1) + day - 1;
    let wall = (((days * 24 + hour) * 60 + minute) * 60 + second) * 1000 + ms;
    match offset_min {
        Some(off) => Ok(Some((wall - off * 60_000) as f64)),
        None => local_ms(cfg, year, wall).map(Some),
    }
}

/// parseSince: `30m`, `2h`, `7d`, `1w` (or seconds) before `now`, or an ISO
/// date, in epoch ms; `None` when unreadable.
pub fn parse_since(cfg: &Config, s: &str, now: f64) -> Result<Option<f64>, HandBack> {
    // `/^(\d+(?:\.\d+)?)\s*(s|m|h|d|w)$/i` on the trimmed text.
    let t = js::trim(s);
    let int = t.bytes().take_while(u8::is_ascii_digit).count();
    let num_len = match (int, t.as_bytes().get(int)) {
        (0, _) => 0,
        (_, Some(b'.')) => match t[int + 1..].bytes().take_while(u8::is_ascii_digit).count() {
            0 => int,
            frac => int + 1 + frac,
        },
        _ => int,
    };
    if num_len > 0 {
        let unit = match t[num_len..].trim_start_matches(js::is_space) {
            "s" | "S" => Some(1e3),
            "m" | "M" => Some(60e3),
            "h" | "H" => Some(3600e3),
            "d" | "D" => Some(86400e3),
            "w" | "W" => Some(7.0 * 86400e3),
            _ => None,
        };
        if let Some(unit) = unit {
            let n: f64 = t[..num_len].parse().map_err(|_| HandBack)?;
            return Ok(Some(now - n * unit));
        }
    }
    date_parse(cfg, s)
}

/// pidAlive: `process.kill(pid, 0)` succeeds, or fails with EPERM (it runs,
/// as someone else). bun refuses a pid that is not a 32-bit integer
/// (ERR_INVALID_ARG_TYPE), which is "not alive" too.
pub fn pid_alive(pid: f64) -> bool {
    if pid.is_nan() || pid <= 0.0 || pid.fract() != 0.0 || pid > f64::from(i32::MAX) {
        return false;
    }
    #[cfg(unix)]
    {
        // SAFETY: signal 0 only checks that the process exists.
        if unsafe { libc::kill(pid as i32, 0) } == 0 {
            return true;
        }
        std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }
    // libuv's kill(pid, 0), as on Windows bun's process.kill runs it.
    #[cfg(windows)]
    {
        crate::stream::pid_alive(pid)
    }
    #[cfg(not(any(unix, windows)))]
    {
        false
    }
}

/// `Date.parse(line.slice(0, 24))` of `ps -o lstart=`'s start time: the
/// fixed `Www Mmm dd hh:mm:ss yyyy` ps prints, in local time; `None` (NaN)
/// for nothing at all. Any other text is read by JavaScriptCore's lenient
/// parser in ways of its own: `HandBack`.
fn lstart_ms(cfg: &Config, head: &str) -> Result<Option<f64>, HandBack> {
    if head.is_empty() {
        return Ok(None);
    }
    const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let b = head.as_bytes();
    if b.len() != 24 || !DAYS.contains(&&head[..3]) || b[3] != b' ' || b[7] != b' ' || b[10] != b' ' || b[13] != b':' || b[16] != b':' || b[19] != b' ' {
        return Err(HandBack);
    }
    let month = MONTHS.iter().position(|m| *m == &head[4..7]).ok_or(HandBack)? as i64 + 1;
    let num = |from: usize, n: usize| -> Result<i64, HandBack> {
        let part = &b[from..from + n];
        part.iter().all(u8::is_ascii_digit).then(|| part.iter().fold(0, |acc, d| acc * 10 + i64::from(d - b'0'))).ok_or(HandBack)
    };
    let day = if b[8] == b' ' { num(9, 1)? } else { num(8, 2)? };
    let (hour, minute, second, year) = (num(11, 2)?, num(14, 2)?, num(17, 2)?, num(20, 4)?);
    let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    let month_days = [31, if leap { 29 } else { 28 }, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31][month as usize - 1];
    if !(1..=month_days).contains(&day) || hour > 23 || minute > 59 || second > 59 {
        return Err(HandBack);
    }
    let wall = (((days_from_civil(year, month, day) * 24 + hour) * 60 + minute) * 60 + second) * 1000;
    local_ms(cfg, year, wall).map(Some)
}

/// senderAlive: is the agent that sent this row still the process at its
/// pid? It must be alive, have started before the message was sent (`ps -o
/// lstart=`), and carry the process name of the recorded CLI when that is
/// one known by name.
pub fn sender_alive(cfg: &Config, row: &SentRow) -> Result<bool, HandBack> {
    let pid = row.asker();
    if !pid_alive(pid) {
        return Ok(false);
    }
    let out = crate::attribution::run_ps(cfg, &["-o", "lstart=,comm=", "-p", &js::num_to_string(pid)]).unwrap_or_default();
    let line = js::trim(&out);
    let units: Vec<u16> = line.encode_utf16().collect();
    let head = String::from_utf16_lossy(&units[..units.len().min(24)]);
    if let Some(started) = lstart_ms(cfg, &head)? {
        if started > row.sent_at + 1000.0 {
            return Ok(false);
        }
    }
    let rest = String::from_utf16_lossy(&units[units.len().min(24)..]);
    let comm = crate::attribution::basename(js::trim(&rest));
    if let Some(cli) = row.cli.as_deref() {
        if !cli.is_empty() && crate::attribution::is_known_cli(cli) && !comm.is_empty() && crate::attribution::agent_cli(&comm) != Some(cli) {
            return Ok(false);
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pids() {
        assert!(pid_alive(f64::from(std::process::id())));
        for dead in [0.0, -1.0, 1.5, f64::NAN, 2_147_483_648.0, 2_147_480_000.0] {
            assert!(!pid_alive(dead), "{dead}");
        }
    }

    #[test]
    fn ps_start_times() {
        let c = Config::for_tests(&[]);
        assert_eq!(lstart_ms(&c, ""), Ok(None));
        let a = lstart_ms(&c, "Thu Dec  3 10:00:00 2026").unwrap().unwrap();
        assert_eq!(lstart_ms(&c, "Thu Dec 03 10:00:01 2026"), Ok(Some(a + 1000.0)));
        assert!(lstart_ms(&c, "Sat Feb 29 23:59:59 2028").unwrap().is_some());
        // What JavaScriptCore reads its own way (an unknown day name, a 30th of
        // February, a 60th second, lower case) is not answered here.
        for s in ["Xyz Dec  3 10:00:00 2026", "Thu Feb 30 10:00:00 2026", "Thu Dec  3 10:00:60 2026", "thu dec  3 10:00:00 2026", "Thu Dec  3 10:00:00 1969", "Thu Dec 3 10:00:00 2026"] {
            assert_eq!(lstart_ms(&c, s), Err(HandBack), "{s}");
        }
    }

    #[test]
    fn since() {
        let c = Config::for_tests(&[]);
        let now = 1_800_000_000_000.0;
        for (s, want) in [("30m", now - 1_800_000.0), (" 2h ", now - 7_200_000.0), ("1.5D", now - 129_600_000.0), ("7 d", now - 604_800_000.0), ("1w", now - 604_800_000.0)] {
            assert_eq!(parse_since(&c, s, now), Ok(Some(want)), "{s}");
        }
        assert_eq!(parse_since(&c, "2026-12-01", now), Ok(Some(1_796_083_200_000.0)));
        assert_eq!(parse_since(&c, "2026-01-01T10:00Z", now), Ok(Some(1_767_261_600_000.0)));
        assert_eq!(parse_since(&c, "2026-13-01", now), Ok(None));
        assert_eq!(parse_since(&c, "Dec 1 2026", now), Err(HandBack));
        assert_eq!(parse_since(&c, "1.h", now), Err(HandBack));
    }
}
