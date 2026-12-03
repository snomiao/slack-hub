//! `slack sent [query]` (ts/cli.ts 7568-7612): what this machine posted and
//! who sent it, from the sent log (rs/src/sentlog.rs; ts/sentlog.ts
//! querySent, parseSince) — newest first, as text (formatSentRow) or one
//! JSON object per row. A `Native::Handler`; the middleware asks no token.
//!
//! The log is opened as the TypeScript opens it, so a read creates it. A
//! row the TypeScript would print through its runtime's coercions (a blob,
//! text where a number belongs) and a `--since` that is not `30m`/`2h`/…
//! nor an ISO date of the shapes below are the JavaScript's to answer.

use crate::attribution::hub_env;
use crate::config::{Config, HandBack};
use crate::middleware::Ready;
use crate::sentlog;
use crate::settings;
use crate::yargs::Argv;
use crate::{gate, js, out, tz, writers};
use rusqlite::types::ValueRef;
use serde_json::{Map, Value};

/// A column's value as bun:sqlite hands it to JavaScript.
#[derive(Clone, Debug, PartialEq)]
enum Cell {
    Null,
    /// An INTEGER, which bun turns into a double.
    Num(f64),
    Text(String),
}

impl Cell {
    /// `${v}`.
    fn js_string(&self) -> String {
        match self {
            Cell::Null => "null".into(),
            Cell::Num(n) => js::num_to_string(*n),
            Cell::Text(s) => s.clone(),
        }
    }

    fn truthy(&self) -> bool {
        match self {
            Cell::Null => false,
            Cell::Num(n) => *n != 0.0 && !n.is_nan(),
            Cell::Text(s) => !s.is_empty(),
        }
    }

    fn json(&self) -> Value {
        match self {
            Cell::Null => Value::Null,
            Cell::Num(n) => serde_json::Number::from_f64(*n).map_or(Value::Null, Value::Number),
            Cell::Text(s) => Value::String(s.clone()),
        }
    }
}

/// One row: its columns in the table's order.
struct Row(Vec<(String, Cell)>);

impl Row {
    fn get(&self, key: &str) -> Result<&Cell, HandBack> {
        self.0.iter().find(|(k, _)| k == key).map(|(_, v)| v).ok_or(HandBack)
    }

    fn text(&self, key: &str) -> Result<&str, HandBack> {
        match self.get(key)? {
            Cell::Text(s) => Ok(s),
            _ => Err(HandBack),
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
fn format_row(r: &Row) -> Result<String, HandBack> {
    let text = r.text("text")?;
    let first = js::slice_utf16(&gate::strip_terminal_controls(text.split('\n').next().unwrap_or_default()), 100);
    let where_ = match r.get("permalink")? {
        p if p.truthy() => p.js_string(),
        _ => format!("{}:{}", r.get("channel")?.js_string(), r.get("ts")?.js_string()),
    };
    let cli = match r.get("cli")? {
        Cell::Null => "?".to_string(),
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
    // `r.sent_at / 1000`: null is 0.
    let sent_at = match r.get("sent_at")? {
        Cell::Null => 0.0,
        Cell::Num(n) => *n,
        Cell::Text(_) => return Err(HandBack),
    };
    let kind = r.text("kind")?;
    let to = match r.get("target")? {
        Cell::Null => r.text("channel")?,
        Cell::Text(t) => t,
        Cell::Num(_) => return Err(HandBack),
    };
    Ok(format!(
        "{}  {}  {}  {where_}\n    {first}\n    {}",
        writers::format_ymd_hm(sent_at / 1000.0)?,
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

/// Days from 1970-01-01 to the first of `m` in `y` (proleptic Gregorian).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// `Date.parse(s)` for the ISO shapes JavaScriptCore's ES5 parser takes
/// (measured under bun 1.4.0): `YYYY`, `YYYY-MM`, `YYYY-MM-DD` (UTC), or a
/// date with `THH:mm`, `:ss` and 1-3 digits of `.sss`, then `Z` or
/// `±HH:mm`/`±HHmm`, or nothing for local time. Its checks are kept: a day
/// up to 31 in any month (the 31st of February is the 3rd of March), hour
/// 24 only on the hour. `Ok(None)` is NaN; any other string is handed back
/// (bun's fallback parser reads many more).
fn date_parse(cfg: &Config, s: &str) -> Result<Option<f64>, HandBack> {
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
    let utc = match offset_min {
        Some(off) => wall - off * 60_000,
        None => {
            // Local time: the zone bun uses, where chrono answers for it.
            tz::check_local_clock(cfg)?;
            if !(1970..=2099).contains(&year) {
                return Err(HandBack);
            }
            use chrono::TimeZone;
            let naive = chrono::DateTime::from_timestamp_millis(wall).ok_or(HandBack)?.naive_utc();
            chrono::Local.from_local_datetime(&naive).single().ok_or(HandBack)?.timestamp_millis()
        }
    };
    Ok(Some(utc as f64))
}

/// ts/sentlog.ts parseSince: `30m`, `2h`, `7d`, `1w` (or seconds), or an ISO
/// date, in epoch ms; `None` when unreadable.
fn parse_since(cfg: &Config, s: &str, now: f64) -> Result<Option<f64>, HandBack> {
    // `/^(\d+(?:\.\d+)?)\s*(s|m|h|d|w)$/i` on the trimmed text.
    let t = js::trim(s);
    let num_len = {
        let int = t.bytes().take_while(u8::is_ascii_digit).count();
        if int == 0 {
            0
        } else if t.as_bytes().get(int) == Some(&b'.') {
            let frac = t[int + 1..].bytes().take_while(u8::is_ascii_digit).count();
            if frac > 0 {
                int + 1 + frac
            } else {
                int
            }
        } else {
            int
        }
    };
    if num_len > 0 {
        let rest = t[num_len..].trim_start_matches(js::is_space);
        let unit = match rest {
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

/// ts/sentlog.ts sentDbPath as the TypeScript prints it: SLACK_HUB_SENT_DB
/// as given, else `path.join(HOME, ".config/slack-cli/sent.sqlite")`.
fn db_path_text(cfg: &Config) -> Result<String, HandBack> {
    match hub_env(cfg, "SENT_DB").filter(|p| !p.is_empty()) {
        Some(p) => Ok(p.to_string()),
        None => Ok(settings::join(cfg.home().to_str().ok_or(HandBack)?, ".config/slack-cli/sent.sqlite")),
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

/// An optional string option: `None` when absent or empty (`if (argv.x)`).
fn given(argv: &Argv, key: &str) -> Result<Option<String>, HandBack> {
    match argv.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone()).filter(|s| !s.is_empty())),
        Some(_) => Err(HandBack),
    }
}

/// The `sent` handler.
pub fn run(ready: &Ready, argv: &Argv) -> ! {
    // Windows: node's `path` writes `\` in the log's path and resolves
    // --cwd its own way; the JavaScript answers there.
    if cfg!(windows) {
        out::hand_back()
    }
    match answer(ready, argv) {
        Ok(code) => out::exit(code),
        Err(HandBack) => out::hand_back(),
    }
}

fn answer(ready: &Ready, argv: &Argv) -> Result<i32, HandBack> {
    let cfg = &ready.cfg;
    let mut since_ms = None;
    match argv.get("since") {
        None | Some(Value::Null) => {}
        Some(Value::String(s)) => match parse_since(cfg, s, tz::now_ms())? {
            Some(ms) => since_ms = Some(ms),
            None => {
                out::err(&format!("Error: --since needs 30m / 2h / 7d / 1w or an ISO date (got {})", gate::strip_terminal_controls(s)));
                return Ok(1);
            }
        },
        Some(_) => return Err(HandBack),
    }
    // `Number(argv.count) || 50`: an array (given twice) is NaN.
    let limit = match argv.get("count") {
        Some(Value::Array(_)) => 50.0,
        Some(v) => match v.as_f64() {
            Some(n) if n.is_finite() => n,
            _ => return Err(HandBack),
        },
        None => 50.0,
    };
    let limit = if limit == 0.0 { 50.0 } else { limit };
    // A fraction is SQLite's "datatype mismatch".
    if limit.fract() != 0.0 || limit.abs() > 9_007_199_254_740_992.0 {
        return Err(HandBack);
    }
    let query = given(argv, "query")?;
    let channel = given(argv, "channel")?;
    let session = given(argv, "session")?;
    let kind = given(argv, "kind")?;
    let cwd = match given(argv, "cwd")? {
        None => None,
        Some(c) => {
            let raw = crate::profiles_write::resolve(&cfg.cwd, &c);
            Some(match std::fs::canonicalize(&raw) {
                Ok(p) => p.to_str().ok_or(HandBack)?.to_string(),
                Err(_) => raw,
            })
        }
    };

    let path_text = db_path_text(cfg)?;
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
    params.push(Param::Int(limit as i64));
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
                    ValueRef::Text(t) => match std::str::from_utf8(t) {
                        Ok(s) => Cell::Text(s.to_string()),
                        Err(_) => return Ok(None),
                    },
                    ValueRef::Blob(_) => return Ok(None),
                };
                cells.push((name.clone(), cell));
            }
            out.push(Row(cells));
        }
        Ok(Some(out))
    })();
    drop(db);
    let Ok(Some(rows)) = rows else { return Err(HandBack) };
    if rows.iter().any(|r| r.0.iter().any(|(k, _)| k == "__proto__")) {
        return Err(HandBack);
    }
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
    let lines = rows.iter().map(format_row).collect::<Result<Vec<_>, _>>()?;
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
        for s in ["", "yesterday", "1", "2026-1-1", "2026-01-01 10:00", " 2026-01-01", "2026-01-01Z", "2026-01-01T10", "2026-01-01T10:00+09", "2026-01-01T10:00:00.1234Z", "+002026-01-01", "2026-01-01T10:00 "] {
            assert_eq!(date_parse(&c, s), Err(HandBack), "{s}");
        }
    }

    #[test]
    fn relative_times() {
        let c = cfg();
        let now = 1_800_000_000_000.0;
        for (s, want) in [("30m", now - 1_800_000.0), (" 2h ", now - 7_200_000.0), ("1.5D", now - 129_600_000.0), ("7 d", now - 604_800_000.0), ("1w", now - 604_800_000.0), ("10s", now - 10_000.0), ("0m", now)] {
            assert_eq!(parse_since(&c, s, now), Ok(Some(want)), "{s}");
        }
        assert_eq!(parse_since(&c, "1.h", now), Err(HandBack));
        assert_eq!(parse_since(&c, "2026-12-01", now), Ok(Some(1796083200000.0)));
        assert_eq!(like_escape("a_b%c\\d"), "a\\_b\\%c\\\\d");
        assert_eq!(pad_end("ask", 4), "ask ");
        assert_eq!(pad_end("send", 4), "send");
        assert_eq!(pad_end("longer", 4), "longer");
    }
}
