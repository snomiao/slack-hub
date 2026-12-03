//! How the TypeScript reads a target or a timestamp typed on the command
//! line: Slack permalinks (ts/slack.ts parseSlackPermalink), `#chan:<ts>`
//! (ts/cli.ts splitRefTs, parseTargetThread) and ISO stamps
//! (isoToSlackTs, parseInputTs). Pure functions: no request is made here.
//!
//! An `Err(String)` is the message of the Error the TypeScript throws.

use crate::config::{Config, HandBack};

/// What parseSlackPermalink returns.
#[derive(Debug, PartialEq, Eq, Clone)]
pub struct Permalink {
    pub channel: String,
    pub ts: Option<String>,
    pub thread_ts: Option<String>,
}

fn alnum(b: u8) -> bool {
    b.is_ascii_alphanumeric()
}

/// The end of `[A-Za-z0-9]+` from `i` (or `i` when there is none).
fn alnum_run(b: &[u8], i: usize) -> usize {
    let mut j = i;
    while j < b.len() && alnum(b[j]) {
        j += 1;
    }
    j
}

/// The regex of parseSlackPermalink at one start position: the end of
/// `(?:app\.slack\.com\/client\/T[A-Za-z0-9]+|[A-Za-z0-9-]+\.slack\.com\/archives)\/`.
fn host_at(b: &[u8], i: usize) -> Option<usize> {
    let rest = &b[i..];
    if let Some(after) = rest.strip_prefix(b"app.slack.com/client/T") {
        let start = i + rest.len() - after.len();
        let end = alnum_run(b, start);
        if end > start && b.get(end) == Some(&b'/') {
            return Some(end + 1);
        }
    }
    // `[A-Za-z0-9-]+` cannot give back a character that `\.` would take, so
    // only its longest run from here can be followed by the rest.
    let mut j = i;
    while j < b.len() && (alnum(b[j]) || b[j] == b'-') {
        j += 1;
    }
    if j > i && b[j..].starts_with(b".slack.com/archives/") {
        return Some(j + ".slack.com/archives/".len());
    }
    None
}

/// `new URLSearchParams(query).get(name)`: the first value of `name`.
fn search_param(query: &str, name: &str) -> Option<String> {
    let query = query.strip_prefix('?').unwrap_or(query);
    for pair in query.split('&').filter(|p| !p.is_empty()) {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        if form_decode(k) == name {
            return Some(form_decode(v));
        }
    }
    None
}

/// application/x-www-form-urlencoded decoding: `+` is a space, `%XX` a byte,
/// the bytes read as UTF-8 with U+FFFD for what is not.
fn form_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < b.len() && b[i + 1].is_ascii_hexdigit() && b[i + 2].is_ascii_hexdigit() => {
                let hex = std::str::from_utf8(&b[i + 1..i + 3]).unwrap_or("00");
                out.push(u8::from_str_radix(hex, 16).unwrap_or(0));
                i += 2;
            }
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// ts/slack.ts parseSlackPermalink. Both forms, anywhere in `s`:
/// `app.slack.com/client/T…/C…[/p…]`, `<ws>.slack.com/archives/C…[/p…]`,
/// with `?thread_ts=` and `cid=` read from the first `?` in `s` on.
pub fn parse_slack_permalink(s: &str) -> Option<Permalink> {
    let b = s.as_bytes();
    let (start, end) = (0..b.len()).find_map(|i| {
        let after = host_at(b, i)?;
        let end = alnum_run(b, after);
        (end > after).then_some((after, end))
    })?;
    let channel = &s[start..end];
    let digits = |from: usize, n: usize| b.len() >= from + n && b[from..from + n].iter().all(u8::is_ascii_digit);
    let ts = (b[end..].starts_with(b"/p") && digits(end + 2, 16)).then(|| format!("{}.{}", &s[end + 2..end + 12], &s[end + 12..end + 18]));
    let query = s.find('?').map(|q| &s[q..]);
    let thread_ts = query.and_then(|q| search_param(q, "thread_ts"));
    let cid = query.and_then(|q| search_param(q, "cid"));
    Some(Permalink {
        channel: cid.unwrap_or_else(|| channel.to_string()),
        ts,
        // `if (threadTs) result.threadTs = threadTs`: an empty one is left out.
        thread_ts: thread_ts.filter(|t| !t.is_empty()),
    })
}

/// `/^\d{10}\.\d{6}$/`: a Slack message ts as Slack writes it.
#[allow(dead_code)] // shared infrastructure: no native command uses it yet (P5 onwards will)
pub fn is_slack_ts(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 17 && b[10] == b'.' && b[..10].iter().chain(&b[11..]).all(u8::is_ascii_digit)
}

/// `/^\d{4}-\d{2}-\d{2}T/`.
fn looks_iso(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 11 && b[4] == b'-' && b[7] == b'-' && b[10] == b'T' && [0, 1, 2, 3, 5, 6, 8, 9].iter().all(|&i| b[i].is_ascii_digit())
}

/// Days from 1970-01-01 to a proleptic Gregorian date (H. Hinnant).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// `Date.parse("YYYY-MM-DDTHH:MM:SSZ")` in seconds, as JSC reads it: the
/// fields only checked against their ranges (a 31st of February is in
/// March), and 24:00:00 the next day.
fn iso_seconds(f: &[i64; 6]) -> Option<i64> {
    let [y, mo, d, h, mi, s] = *f;
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || mi > 59 || s > 59 || h > 24 || (h == 24 && (mi, s) != (0, 0)) {
        return None;
    }
    Some((days_from_civil(y, mo, 1) + d - 1) * 86_400 + h * 3600 + mi * 60 + s)
}

/// ts/cli.ts isoToSlackTs: `2026-05-11T06:01:04.000100` → `<epoch>.000100`.
pub fn iso_to_slack_ts(iso: &str) -> Result<String, String> {
    let b = iso.as_bytes();
    let shape = b.len() == 26
        && b[4] == b'-' && b[7] == b'-' && b[10] == b'T' && b[13] == b':' && b[16] == b':' && b[19] == b'.'
        && (0..26).filter(|i| ![4, 7, 10, 13, 16, 19].contains(i)).all(|i| b[i].is_ascii_digit());
    if !shape {
        return Err(format!("Invalid message timestamp \"{iso}\" — expected 2026-05-11T06:01:04.000100"));
    }
    let num = |a: usize, z: usize| iso[a..z].parse::<i64>().unwrap_or(0);
    let fields = [num(0, 4), num(5, 7), num(8, 10), num(11, 13), num(14, 16), num(17, 19)];
    match iso_seconds(&fields) {
        Some(sec) => Ok(format!("{sec}.{}", &iso[20..])),
        None => Err(format!("Cannot parse date in \"{iso}\"")),
    }
}

/// ts/cli.ts parseInputTs: an ISO stamp becomes a Slack ts, anything else
/// stays as typed.
pub fn parse_input_ts(s: &str) -> Result<String, String> {
    if looks_iso(s) {
        iso_to_slack_ts(s)
    } else {
        Ok(s.to_string())
    }
}

/// What splitRefTs and parseTargetThread return.
#[derive(Debug, PartialEq, Eq, Clone)]
#[allow(dead_code)] // shared infrastructure: no native command uses it yet (P5 onwards will)
pub struct Ref {
    pub r#ref: String,
    pub ts: Option<String>,
}

#[allow(dead_code)] // shared infrastructure: no native command uses it yet (P5 onwards will)
fn with_ts(r: &str, ts: Option<String>) -> Ref {
    Ref { r#ref: r.to_string(), ts }
}

/// The `<ref>:<ts>` split both functions share; `None` when there is none.
#[allow(dead_code)] // shared infrastructure: no native command uses it yet (P5 onwards will)
fn colon_ts(s: &str) -> Result<Option<Ref>, String> {
    let Some(colon) = s.find(':').filter(|&c| c > 0) else { return Ok(None) };
    let maybe = &s[colon + 1..];
    if is_slack_ts(maybe) {
        return Ok(Some(with_ts(&s[..colon], Some(maybe.to_string()))));
    }
    if looks_iso(maybe) {
        return Ok(Some(with_ts(&s[..colon], Some(iso_to_slack_ts(maybe)?))));
    }
    Ok(None)
}

/// ts/cli.ts splitRefTs: a permalink, `#chan:<ts>`/`@user:<ts>` (Slack or
/// ISO ts), or the ref alone.
#[allow(dead_code)] // shared infrastructure: no native command uses it yet (P5 onwards will)
pub fn split_ref_ts(s: &str) -> Result<Ref, String> {
    if let Some(url) = parse_slack_permalink(s) {
        return Ok(with_ts(&url.channel, url.ts));
    }
    if s.starts_with('#') || s.starts_with('@') {
        if let Some(r) = colon_ts(s)? {
            return Ok(r);
        }
    }
    Ok(with_ts(s, None))
}

/// ts/scope.ts validAliasName.
#[allow(dead_code)] // shared infrastructure: no native command uses it yet (P5 onwards will)
pub fn valid_alias_name(name: &str) -> bool {
    let b = name.as_bytes();
    !b.is_empty()
        && b.len() <= 64
        && (b[0].is_ascii_lowercase() || b[0].is_ascii_digit())
        && b.iter().all(|&c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'.' | b'_' | b'-'))
        && !is_slack_ts(name)
}

/// ts/cli.ts parseTargetThread; `ts` is the thread. A message permalink
/// names its thread (`?thread_ts=`, else its own ts) when
/// `permalink_threads`. A bare alias name would be looked up in the scope's
/// settings files, which only bun's YAML reads: whenever one of them is
/// there (Config::load has already handed back for a settings.yml), the
/// invocation is handed back.
#[allow(dead_code)] // shared infrastructure: no native command uses it yet (P5 onwards will)
pub fn parse_target_thread(cfg: &Config, s: &str, permalink_threads: bool) -> Result<Result<Ref, String>, HandBack> {
    if let Some(url) = parse_slack_permalink(s) {
        let ts = if permalink_threads { url.thread_ts.or(url.ts) } else { None };
        return Ok(Ok(with_ts(&url.channel, ts)));
    }
    match colon_ts(s) {
        Err(e) => return Ok(Err(e)),
        Ok(Some(r)) => return Ok(Ok(r)),
        Ok(None) => {}
    }
    if valid_alias_name(s) && cfg.scope_dirs().iter().any(|d| !absent(&d.join("settings.local.yml"))) {
        return Err(HandBack);
    }
    Ok(Ok(with_ts(s, None)))
}

/// A path `readFileSync` reports as ENOENT.
#[allow(dead_code)] // shared infrastructure: no native command uses it yet (P5 onwards will)
fn absent(p: &std::path::Path) -> bool {
    matches!(std::fs::metadata(p), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pl(channel: &str, ts: Option<&str>, thread_ts: Option<&str>) -> Option<Permalink> {
        Some(Permalink { channel: channel.into(), ts: ts.map(Into::into), thread_ts: thread_ts.map(Into::into) })
    }

    // Each expectation is what bun 1.4 gives for the TypeScript function
    // (parseSlackPermalink imported from ts/slack.ts; isoToSlackTs and
    // splitRefTs copied out of ts/cli.ts verbatim).
    #[test]
    fn permalinks() {
        assert_eq!(parse_slack_permalink("https://acme.slack.com/archives/C00000001/p1700000000000100"), pl("C00000001", Some("1700000000.000100"), None));
        assert_eq!(parse_slack_permalink("https://app.slack.com/client/T00000001/C00000001"), pl("C00000001", None, None));
        assert_eq!(parse_slack_permalink("https://app.slack.com/client/T0/C1/p17000000000001009"), pl("C1", Some("1700000000.000100"), None));
        assert_eq!(parse_slack_permalink("#https://a-b.slack.com/archives/G1/p170000000000010?thread_ts=1.2&cid=D9"), pl("D9", None, Some("1.2")));
        assert_eq!(parse_slack_permalink("x?cid=&thread_ts= https://w.slack.com/archives/C1/p1700000000000100"), pl("", Some("1700000000.000100"), Some(" https://w.slack.com/archives/C1/p1700000000000100")));
        assert_eq!(parse_slack_permalink("w.slack.com/archives/C1?thread_ts=a+b%2Fc%ZZ%e3%81&thread_ts=2"), pl("C1", None, Some("a b/c%ZZ\u{FFFD}")));
        assert_eq!(parse_slack_permalink("https://app.slack.com/client/T0/archives/x.slack.com/archives/C7"), pl("archives", None, None));
        assert_eq!(parse_slack_permalink("https://slack.com/archives/C1"), None);
        assert_eq!(parse_slack_permalink("https://w.slack.com/archives//C1"), None);
        assert_eq!(parse_slack_permalink("#general"), None);
    }

    #[test]
    fn timestamps() {
        assert_eq!(iso_to_slack_ts("2026-05-11T06:01:04.000100"), Ok("1778479264.000100".into()));
        assert_eq!(iso_to_slack_ts("2026-02-30T00:00:00.000001"), Ok("1772409600.000001".into()));
        assert_eq!(iso_to_slack_ts("2026-01-01T24:00:00.000000"), Ok("1767312000.000000".into()));
        assert_eq!(iso_to_slack_ts("1969-12-31T23:59:59.000000"), Ok("-1.000000".into()));
        assert_eq!(iso_to_slack_ts("0000-01-01T00:00:00.000000"), Ok("-62167219200.000000".into()));
        assert_eq!(iso_to_slack_ts("2026-13-01T00:00:00.000000"), Err("Cannot parse date in \"2026-13-01T00:00:00.000000\"".into()));
        assert_eq!(iso_to_slack_ts("2026-01-01T24:00:01.000000"), Err("Cannot parse date in \"2026-01-01T24:00:01.000000\"".into()));
        assert_eq!(iso_to_slack_ts("2026-01-01T00:00:00.0001"), Err("Invalid message timestamp \"2026-01-01T00:00:00.0001\" — expected 2026-05-11T06:01:04.000100".into()));
        assert_eq!(parse_input_ts("2026-01-01Tx"), Err("Invalid message timestamp \"2026-01-01Tx\" — expected 2026-05-11T06:01:04.000100".into()));
        assert_eq!(parse_input_ts("1700000000.000100"), Ok("1700000000.000100".into()));
        assert_eq!(parse_input_ts("２０２６-01-01T"), Ok("２０２６-01-01T".into()));
    }

    #[test]
    fn refs() {
        let r = |r: &str, ts: Option<&str>| Ok(Ref { r#ref: r.into(), ts: ts.map(Into::into) });
        assert_eq!(split_ref_ts("#general:1700000000.000100"), r("#general", Some("1700000000.000100")));
        assert_eq!(split_ref_ts("@alice:2026-05-11T06:01:04.000100"), r("@alice", Some("1778479264.000100")));
        assert_eq!(split_ref_ts("C00000001:1700000000.000100"), r("C00000001:1700000000.000100", None));
        assert_eq!(split_ref_ts("#a:b:1700000000.000100"), r("#a:b:1700000000.000100", None));
        assert_eq!(split_ref_ts("#a:2026-01-01T"), Err("Invalid message timestamp \"2026-01-01T\" — expected 2026-05-11T06:01:04.000100".into()));
        assert_eq!(split_ref_ts(":1700000000.000100"), r(":1700000000.000100", None));
        assert_eq!(split_ref_ts("https://acme.slack.com/archives/C1/p1700000000000100?thread_ts=1699999999.000001"), r("C1", Some("1700000000.000100")));
        assert!(valid_alias_name("deploy-1.x") && !valid_alias_name("Deploy") && !valid_alias_name("1700000000.000100") && !valid_alias_name("-a"));
        assert!(valid_alias_name(&"a".repeat(64)) && !valid_alias_name(&"a".repeat(65)) && !valid_alias_name(""));
    }
}
