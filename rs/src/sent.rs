//! `slack sent [query]` (ts/cli.ts 7568-7612): what this machine posted and
//! who sent it, from the sent log (rs/src/sentlog.rs; ts/sentlog.ts
//! querySent, parseSince) — newest first, as text (formatSentRow) or one
//! JSON object per row. A `Native::Handler`; the middleware asks no token.
//!
//! The log is opened as the TypeScript opens it, so a read creates it. A
//! `--count` SQLite refuses is its error (`datatype mismatch`, exit 1), an
//! option given twice is `String(array)` as the TypeScript has it, text not
//! in UTF-8 is read with U+FFFD, a blob is the Uint8Array bun gives (in
//! `--json`). A row the text format would trip over with a TypeError (a blob
//! or a number where it splits or pads text) is a plain error (Rust-only).
//! Only a `--since` JavaScript's free-form date parser alone reads (`Jan 1
//! 2026`) still goes to the JavaScript (sentlog::parse_since).

use crate::attribution::hub_env;
use crate::config::{Config, HandBack};
use crate::middleware::Ready;
use crate::sentlog::{self, parse_since};
#[cfg(test)]
use crate::sentlog::date_parse;
use crate::settings;
use crate::yargs::Argv;
use crate::{gate, js, out, tz, writers};
use rusqlite::types::ValueRef;
use serde_json::{Map, Value};

/// A column's value as bun:sqlite hands it to JavaScript.
#[derive(Clone, Debug, PartialEq)]
enum Cell {
    /// A column the table does not have: `undefined`.
    Undefined,
    Null,
    /// An INTEGER, which bun turns into a double.
    Num(f64),
    Text(String),
    /// A BLOB: a Uint8Array.
    Blob(Vec<u8>),
}

impl Cell {
    /// `${v}`.
    fn js_string(&self) -> String {
        match self {
            Cell::Undefined => "undefined".into(),
            Cell::Null => "null".into(),
            Cell::Num(n) => js::num_to_string(*n),
            Cell::Text(s) => s.clone(),
            Cell::Blob(b) => b.iter().map(u8::to_string).collect::<Vec<_>>().join(","),
        }
    }

    fn truthy(&self) -> bool {
        match self {
            Cell::Undefined | Cell::Null => false,
            Cell::Num(n) => *n != 0.0 && !n.is_nan(),
            Cell::Text(s) => !s.is_empty(),
            Cell::Blob(_) => true,
        }
    }

    fn json(&self) -> Value {
        match self {
            Cell::Undefined | Cell::Null => Value::Null,
            Cell::Num(n) => serde_json::Number::from_f64(*n).map_or(Value::Null, Value::Number),
            Cell::Text(s) => Value::String(s.clone()),
            // JSON.stringify of a Uint8Array: its indices as keys.
            Cell::Blob(b) => Value::Object(b.iter().enumerate().map(|(i, x)| (i.to_string(), Value::from(*x))).collect()),
        }
    }
}

/// One row: its columns in the table's order.
struct Row(Vec<(String, Cell)>);

/// A row the text format cannot print: its JavaScript would throw a
/// TypeError there (`r.text.split is not a function`).
#[derive(Debug, PartialEq)]
struct OddRow;

impl Row {
    fn get(&self, key: &str) -> Result<&Cell, OddRow> {
        Ok(self.0.iter().find(|(k, _)| k == key).map_or(&Cell::Undefined, |(_, v)| v))
    }

    /// A column the TypeScript calls a string method on.
    fn text(&self, key: &str) -> Result<&str, OddRow> {
        match self.get(key)? {
            Cell::Text(s) => Ok(s),
            _ => Err(OddRow),
        }
    }

    /// `JSON.stringify(r)`.
    fn json(&self) -> String {
        let mut m = Map::new();
        for (k, v) in &self.0 {
            m.insert(k.clone(), v.json());
        }
        js::stringify(&Value::Object(m))
    }
}

/// `s.padEnd(n)` in UTF-16 code units.
fn pad_end(s: &str, n: usize) -> String {
    let len = js::utf16_len(s);
    format!("{s}{}", " ".repeat(n.saturating_sub(len)))
}

/// ts/cli.ts formatSentRow: when, what, where, then who.
fn format_row(r: &Row) -> Result<String, OddRow> {
    let text = r.text("text")?;
    let first = js::slice_utf16(&gate::strip_terminal_controls(text.split('\n').next().unwrap_or_default()), 100);
    let where_ = match r.get("permalink")? {
        p if p.truthy() => p.js_string(),
        _ => format!("{}:{}", r.get("channel")?.js_string(), r.get("ts")?.js_string()),
    };
    let cli = match r.get("cli")? {
        Cell::Null | Cell::Undefined => "?".to_string(),
        c if c.truthy() => c.js_string(),
        _ => String::new(),
    };
    let session = r.get("session_id")?;
    let agent_pid = r.get("agent_pid")?;
    let branch = r.get("git_branch")?;
    let who = [
        cli,
        if session.truthy() { format!("session={}", session.js_string()) } else { String::new() },
        if agent_pid.truthy() { format!("pid={}", agent_pid.js_string()) } else { format!("pid={}", r.get("pid")?.js_string()) },
        if branch.truthy() { format!("branch={}", branch.js_string()) } else { String::new() },
        format!("cwd={}", r.get("cwd")?.js_string()),
    ]
    .into_iter()
    .filter(|s| !s.is_empty())
    .collect::<Vec<_>>()
    .join("  ");
    // `r.sent_at / 1000`: `Number(x)` of it (null is 0).
    let sent_at = match r.get("sent_at")? {
        Cell::Null => 0.0,
        Cell::Num(n) => *n,
        Cell::Text(t) => js::string_to_number(t),
        Cell::Undefined => f64::NAN,
        Cell::Blob(b) => js::string_to_number(&Cell::Blob(b.clone()).js_string()),
    };
    let kind = r.text("kind")?;
    let to = match r.get("target")? {
        Cell::Null | Cell::Undefined => r.text("channel")?,
        Cell::Text(t) => t,
        _ => return Err(OddRow),
    };
    Ok(format!(
        "{}  {}  {}  {where_}\n    {first}\n    {}",
        writers::format_ymd_hm(sent_at / 1000.0).map_err(|_| OddRow)?,
        pad_end(kind, 4),
        gate::strip_terminal_controls(to),
        gate::strip_terminal_controls(&who)
    ))
}

/// ts/sentlog.ts likeEscape.
fn like_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if matches!(c, '\\' | '%' | '_') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// ts/sentlog.ts sentDbPath as the TypeScript prints it: SLACK_HUB_SENT_DB
/// as given, else `path.join(HOME, ".config/slack-cli/sent.sqlite")`.
fn db_path_text(cfg: &Config) -> String {
    match hub_env(cfg, "SENT_DB").filter(|p| !p.is_empty()) {
        Some(p) => p.to_string(),
        None => settings::join(&cfg.home().to_string_lossy(), ".config/slack-cli/sent.sqlite"),
    }
}

/// The message bun:sqlite's error carries: SQLite's own.
fn sqlite_message(e: &rusqlite::Error) -> String {
    match e {
        rusqlite::Error::SqliteFailure(f, Some(m)) if !m.is_empty() => {
            let _ = f;
            m.clone()
        }
        rusqlite::Error::SqliteFailure(f, _) => rusqlite::ffi::code_to_str(f.extended_code).to_string(),
        e => e.to_string(),
    }
}

/// What the query is bound with.
enum Param {
    Text(String),
    Real(f64),
    Int(i64),
}

impl rusqlite::ToSql for Param {
    fn to_sql(&self) -> rusqlite::Result<rusqlite::types::ToSqlOutput<'_>> {
        Ok(match self {
            Param::Text(s) => s.as_str().into(),
            Param::Real(f) => (*f).into(),
            Param::Int(i) => (*i).into(),
        })
    }
}

/// An optional string option: `None` when not truthy (`if (argv.x)`), else
/// `String(argv.x)` (an option given twice is its values joined by `,`).
fn given(argv: &Argv, key: &str) -> Option<String> {
    js::truthy(argv.get(key)).then(|| js::to_string(argv.get(key)))
}

/// The `sent` handler.
pub fn run(ready: &Ready, argv: &Argv) -> ! {
    match answer(ready, argv) {
        Ok(code) => out::exit(code),
        Err(HandBack) => out::hand_back(),
    }
}

fn answer(ready: &Ready, argv: &Argv) -> Result<i32, HandBack> {
    let cfg = &ready.cfg;
    let mut since_ms = None;
    // `argv.since !== undefined`: `parseSince(String(argv.since))`.
    if let Some(v) = argv.get("since").filter(|v| !v.is_null()) {
        let s = js::to_string(Some(v));
        match parse_since(cfg, &s, tz::now_ms())? {
            Some(ms) => since_ms = Some(ms),
            None => {
                out::err(&format!("Error: --since needs 30m / 2h / 7d / 1w or an ISO date (got {})", gate::strip_terminal_controls(&s)));
                return Ok(1);
            }
        }
    }
    // `Number(argv.count) || 50` (an array, given twice, is NaN).
    let limit = match js::to_number(argv.get("count")) {
        n if n.is_nan() || n == 0.0 => 50.0,
        n => n,
    };
    let query = given(argv, "query");
    let channel = given(argv, "channel");
    let session = given(argv, "session");
    let kind = given(argv, "kind");
    // `realpathSync(resolve(cwd))`, else `resolve(cwd)`.
    let cwd = given(argv, "cwd").map(|c| settings::realpath(&settings::resolve(cfg, &c)));

    let path_text = db_path_text(cfg);
    // Opening it creates it, as the TypeScript does.
    let Some(db) = sentlog::open_sent_log(cfg) else {
        out::err(&format!("Error: {}\n  ({path_text})", sentlog::SENT_LOG_UNAVAILABLE));
        return Ok(1);
    };
    let mut wh: Vec<&str> = Vec::new();
    let mut params: Vec<Param> = Vec::new();
    if let Some(q) = &query {
        wh.push("text LIKE ? ESCAPE '\\'");
        params.push(Param::Text(format!("%{}%", like_escape(q))));
    }
    if let Some(c) = &channel {
        wh.push("(channel = ? OR target = ?)");
        params.push(Param::Text(c.clone()));
        params.push(Param::Text(c.clone()));
    }
    if let Some(s) = since_ms {
        wh.push("sent_at >= ?");
        params.push(Param::Real(s));
    }
    if let Some(s) = &session {
        wh.push("session_id LIKE ? ESCAPE '\\'");
        params.push(Param::Text(format!("{}%", like_escape(s))));
    }
    if let Some(c) = &cwd {
        wh.push("cwd LIKE ? ESCAPE '\\'");
        params.push(Param::Text(format!("{}%", like_escape(c))));
    }
    if let Some(k) = &kind {
        wh.push("kind = ?");
        params.push(Param::Text(k.clone()));
    }
    let sql = format!(
        "SELECT * FROM sent{} ORDER BY sent_at DESC, id DESC LIMIT ?",
        if wh.is_empty() { String::new() } else { format!(" WHERE {}", wh.join(" AND ")) }
    );
    // bun binds a whole number SQLite can hold as an integer, anything else
    // as a real, which LIMIT refuses ("datatype mismatch").
    params.push(if limit.fract() == 0.0 && (-9.223_372_036_854_776e18..9.223_372_036_854_776e18).contains(&limit) { Param::Int(limit as i64) } else { Param::Real(limit) });
    // Whatever SQLite or a row says that the TypeScript would meet in its
    // runtime's words (an error thrown, a blob) is the JavaScript's.
    let rows = (|| -> rusqlite::Result<Option<Vec<Row>>> {
        let mut stmt = db.prepare(&sql)?;
        let names: Vec<String> = stmt.column_names().map(str::to_string).collect();
        let mut rows = stmt.query(rusqlite::params_from_iter(params.iter()))?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            let mut cells = Vec::with_capacity(names.len());
            for (i, name) in names.iter().enumerate() {
                let cell = match row.get_ref(i)? {
                    ValueRef::Null => Cell::Null,
                    ValueRef::Integer(n) => Cell::Num(n as f64),
                    ValueRef::Real(f) => Cell::Num(f),
                    ValueRef::Text(t) => Cell::Text(String::from_utf8_lossy(t).into_owned()),
                    ValueRef::Blob(b) => Cell::Blob(b.to_vec()),
                };
                cells.push((name.clone(), cell));
            }
            out.push(Row(cells));
        }
        Ok(Some(out))
    })();
    drop(db);
    // What SQLite throws is the handler's error: its message, exit 1.
    let rows = match rows {
        Ok(Some(rows)) => rows,
        Ok(None) => Vec::new(),
        Err(e) => {
            out::err(&sqlite_message(&e));
            return Ok(1);
        }
    };
    if js::truthy(argv.get("json")) {
        for r in &rows {
            out::out(&r.json());
        }
        return Ok(0);
    }
    if rows.is_empty() {
        out::err(&format!("No sent messages match (log: {path_text})."));
        return Ok(0);
    }
    tz::check_local_clock(cfg)?;
    let Ok(lines) = rows.iter().map(format_row).collect::<Result<Vec<_>, _>>() else {
        out::err("Error: the sent log holds a row slack-hub did not write (a blob, or a number where text belongs)");
        return Ok(1);
    };
    for l in lines {
        out::out(&l);
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> Config {
        Config::for_tests(&[("TZ", "Asia/Tokyo")])
    }

    /// What bun 1.4.0 gives for `Date.parse` (TZ=Asia/Tokyo).
    #[test]
    fn dates_as_jsc_parses_them() {
        std::env::set_var("TZ", "Asia/Tokyo");
        let c = cfg();
        for (s, want) in [
            ("2026-01-01", Some(1767225600000.0)),
            ("2026", Some(1767225600000.0)),
            ("2026-01", Some(1767225600000.0)),
            ("2026-01-01T10:00", Some(1767229200000.0)),
            ("2026-01-01t10:00", Some(1767229200000.0)),
            ("2026-01-01T10:00z", Some(1767261600000.0)),
            ("2026-01-01T10:00:00.5", Some(1767229200500.0)),
            ("2026-01-01T10:00Z", Some(1767261600000.0)),
            ("2026-01-01T10:00+0900", Some(1767229200000.0)),
            ("2026-01-01T10:00-0130", Some(1767267000000.0)),
            ("2026-01-01T10:00+23:59", Some(1767175260000.0)),
            ("2026-01-01T10:00-00:00", Some(1767261600000.0)),
            ("2026-02-29", Some(1772323200000.0)),
            ("2026-02-31", Some(1772496000000.0)),
            ("2026-04-31", Some(1777593600000.0)),
            ("2026-01-01T24:00:00", Some(1767279600000.0)),
            ("2026-01-01T24:00:00.000", Some(1767279600000.0)),
            ("2026-01-01T23:59:59.999", Some(1767279599999.0)),
            ("2026-01-01T10:00:59", Some(1767229259000.0)),
            ("1970-01-01", Some(0.0)),
            ("0000-01-01", Some(-62167219200000.0)),
            ("9999-12-31", Some(253402214400000.0)),
            ("2026-01-01T10:00:00.12Z", Some(1767261600120.0)),
            ("2026-02-32", None),
            ("2026-01-00", None),
            ("2026-00-01", None),
            ("2026-13-01", None),
            ("2026-01-01T24:01", None),
            ("2026-01-01T24:00:00.001", None),
            ("2026-01-01T10:60", None),
            ("2026-01-01T10:00:60", None),
            ("2026-01-01T10:00+24:00", None),
            ("2026-01-01T10:00:00+09:60", None),
        ] {
            assert_eq!(date_parse(&c, s), Ok(want), "{s}");
        }
        // The forms JavaScriptCore's fallback parser reads, as bun 1.4.0 gives them.
        for (s, want) in [
            ("", None), ("yesterday", None), ("1", Some(978274800000.0)), ("2026-1-1", Some(1767193200000.0)),
            ("2026-01-01 10:00", Some(1767229200000.0)), (" 2026-01-01", Some(1767193200000.0)), ("2026-01-01Z", Some(1767225600000.0)),
            ("2026-01-01T10", None), ("2026-01-01T10:00+09", None), ("2026-01-01T10:00:00.1234Z", Some(1767261600123.0)),
            ("+002026-01-01", Some(1767225600000.0)), ("2026-01-01T10:00 ", None),
        ] {
            assert_eq!(date_parse(&c, s), Ok(want), "{s}");
        }
    }

    #[test]
    fn relative_times() {
        let c = cfg();
        let now = 1_800_000_000_000.0;
        for (s, want) in [("30m", now - 1_800_000.0), (" 2h ", now - 7_200_000.0), ("1.5D", now - 129_600_000.0), ("7 d", now - 604_800_000.0), ("1w", now - 604_800_000.0), ("10s", now - 10_000.0), ("0m", now)] {
            assert_eq!(parse_since(&c, s, now), Ok(Some(want)), "{s}");
        }
        assert_eq!(parse_since(&c, "1.h", now), Ok(None));
        assert_eq!(parse_since(&c, "2026-12-01", now), Ok(Some(1796083200000.0)));
        assert_eq!(like_escape("a_b%c\\d"), "a\\_b\\%c\\\\d");
        assert_eq!(pad_end("ask", 4), "ask ");
        assert_eq!(pad_end("send", 4), "send");
        assert_eq!(pad_end("longer", 4), "longer");
    }
}
