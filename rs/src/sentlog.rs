//! ts/sentlog.ts's log: every message `send`/`reply` (kind send), `edit`/
//! `tick` (edit), `ask` and `poll` posted, in SQLite at $SLACK_HUB_SENT_DB or
//! ~/.config/slack-cli/sent.sqlite, owner-only. Fail-soft: a message that was
//! posted is never reported as failed because the bookkeeping failed; a
//! warning on stderr says so instead.

use crate::attribution::{attribution_enabled, hub_env, Attribution};
use crate::config::Config;
use crate::out;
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
