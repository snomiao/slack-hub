//! ts/slack-app.ts scanLevelDbSessions: the Slack sessions (`xoxc-` tokens,
//! with the workspace's URL and name when they are near) in a LevelDB folder
//! of local storage: the Slack desktop app's, or a Chrome profile's.
//!
//! The TypeScript reads each file as latin1 text, one character per byte, so
//! its string positions are byte positions: this works on the bytes, and a
//! value found is a string of those characters (UTF-8 in the file shows as
//! mojibake, as it does in the TypeScript's output).

use super::{leveldb, Fault};
use std::path::Path;

/// One session found: ts/slack-app.ts SlackAppSession.
#[derive(Clone, Debug, PartialEq)]
pub struct Session {
    pub token: String,
    pub cookie: Option<String>,
    pub team_id: String,
    pub team_name: Option<String>,
    pub url: Option<String>,
}

impl Session {
    /// `s.teamName ?? s.teamId`.
    pub fn team_label(&self) -> &str {
        self.team_name.as_deref().unwrap_or(&self.team_id)
    }
}

/// `buf.toString("latin1")`.
pub fn latin1(bytes: &[u8]) -> String {
    bytes.iter().map(|b| char::from(*b)).collect()
}

/// The text of one file as the TypeScript reads it: a table (.ldb) with its
/// blocks decompressed (or as it is, when that yields nothing), a log as it
/// is; nothing when it cannot be read.
fn file_text(path: &Path, ldb: bool) -> Vec<u8> {
    let Ok(raw) = std::fs::read(path) else { return Vec::new() };
    if ldb {
        let d = leveldb::ldb_decompressed_bytes(&raw);
        if !d.is_empty() {
            return d;
        }
    }
    raw
}

/// The first match of `/"url":"(https:\/\/[a-z0-9-]+\.slack\.com\/)"/`.
fn url_in(ctx: &[u8]) -> Option<&[u8]> {
    const HEAD: &[u8] = b"\"url\":\"";
    const SCHEME: &[u8] = b"https://";
    const TAIL: &[u8] = b".slack.com/\"";
    (0..ctx.len()).find_map(|p| {
        let rest = ctx[p..].strip_prefix(HEAD)?.strip_prefix(SCHEME)?;
        let run = rest.iter().take_while(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || **c == b'-').count();
        (run > 0 && rest[run..].starts_with(TAIL)).then(|| &ctx[p + HEAD.len()..p + HEAD.len() + SCHEME.len() + run + TAIL.len() - 1])
    })
}

/// The first match of `/"(?:team_name|name)":"([^"]{2,60})"/`.
pub fn name_in(ctx: &[u8]) -> Option<&[u8]> {
    (0..ctx.len()).find_map(|p| {
        let rest = ctx[p..].strip_prefix(b"\"team_name\":\"").or_else(|| ctx[p..].strip_prefix(b"\"name\":\""))?;
        let n = rest.iter().position(|c| *c == b'"')?;
        (2..=60).contains(&n).then(|| &rest[..n])
    })
}

/// `s.slice(max(0, at - before), min(len, at + after))`.
fn window(s: &[u8], at: usize, around: usize) -> &[u8] {
    &s[at.saturating_sub(around)..(at + around).min(s.len())]
}

/// `haystack.indexOf(needle)`.
fn index_of(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// Every match of `/"token":"(xoxc-[^"]+)"/g`: (index, token).
fn tokens(content: &[u8]) -> Vec<(usize, &[u8])> {
    const HEAD: &[u8] = b"\"token\":\"";
    let mut out = Vec::new();
    let mut i = 0;
    while i < content.len() {
        let rest = &content[i..];
        if let Some(after) = rest.strip_prefix(HEAD).filter(|r| r.starts_with(b"xoxc-")) {
            if let Some(q) = after[5..].iter().position(|c| *c == b'"') {
                if q > 0 {
                    let token = &after[..5 + q];
                    out.push((i, token));
                    i += HEAD.len() + token.len() + 1;
                    continue;
                }
            }
        }
        i += 1;
    }
    out
}

/// The files of a LevelDB folder as readdirSync lists them, filtered to
/// tables and logs.
fn files(dir: &Path) -> Result<Vec<String>, Fault> {
    Ok(super::read_dir(dir)?.into_iter().filter(|f| f.ends_with(".ldb") || f.ends_with(".log")).collect())
}

/// scanLevelDbSessions(dbPath).
pub fn scan(dir: &Path) -> Result<Vec<Session>, Fault> {
    if !super::exists(dir) {
        return Ok(Vec::new());
    }
    let names = files(dir)?;
    if names.is_empty() {
        return Ok(Vec::new());
    }
    let texts: Vec<Vec<u8>> = names.iter().map(|f| file_text(&dir.join(f), f.ends_with(".ldb"))).collect();
    // A Map by team id: a key set again keeps its place.
    let mut sessions: Vec<Session> = Vec::new();
    for content in &texts {
        for (at, token) in tokens(content) {
            let team_id = token.split(|c| *c == b'-').nth(1).unwrap_or(b"");
            if team_id.is_empty() || token.len() < 40 {
                continue;
            }
            let ctx = window(content, at, 2000);
            let url = url_in(ctx).map(latin1);
            let name = name_in(ctx).map(latin1);
            let team_id = latin1(team_id);
            let existing = sessions.iter().position(|s| s.team_id == team_id);
            if let Some(i) = existing {
                if token.len() <= sessions[i].token.len() {
                    continue;
                }
            }
            let prev = existing.map(|i| sessions[i].clone());
            let entry = Session {
                token: latin1(token),
                cookie: None,
                team_id,
                url: url.or_else(|| prev.as_ref().and_then(|p| p.url.clone())),
                team_name: name.or_else(|| prev.as_ref().and_then(|p| p.team_name.clone())),
            };
            match existing {
                Some(i) => sessions[i] = entry,
                None => sessions.push(entry),
            }
        }
    }
    // Names still missing: near the team id, or the URL's subdomain, in all
    // the files' text with every byte outside printable ASCII as a space.
    let printable: Vec<Vec<u8>> = texts.iter().map(|t| t.iter().map(|c| if (0x20..=0x7e).contains(c) { *c } else { b' ' }).collect()).collect();
    let all = printable.join(&b' ');
    for session in &mut sessions {
        if session.team_name.is_some() {
            continue;
        }
        let id: Vec<u8> = session.team_id.chars().map(|c| c as u32 as u8).collect();
        if let Some(at) = index_of(&all, &id) {
            if let Some(name) = name_in(window(&all, at, 500)) {
                session.team_name = Some(latin1(name));
                continue;
            }
        }
        let Some(url) = &session.url else { continue };
        // url_in matched it, so it has a subdomain of [a-z0-9-]+.
        let slug = &url["https://".len()..url.len() - ".slack.com/".len()];
        if let Some(at) = index_of(&all, slug.as_bytes()) {
            if let Some(name) = name_in(window(&all, at, 500)) {
                session.team_name = Some(latin1(name));
                continue;
            }
        }
        session.team_name = Some(
            slug.split('-')
                .map(|w| {
                    let mut c = w.chars();
                    c.next().map(|f| f.to_ascii_uppercase().to_string() + c.as_str()).unwrap_or_default()
                })
                .collect::<Vec<_>>()
                .join(" "),
        );
    }
    Ok(sessions)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn regexes() {
        assert_eq!(url_in(br#"x "url":"https://acme-1.slack.com/" "url":"https://b.slack.com/""#), Some(&b"https://acme-1.slack.com/"[..]));
        assert_eq!(url_in(br#""url":"https://Acme.slack.com/" "url":"https://.slack.com/""#), None);
        assert_eq!(name_in(br#""name":"a" "team_name":"Acme Corp""#), Some(&b"Acme Corp"[..]));
        assert_eq!(name_in(format!("\"name\":\"{}\" \"name\":\"ok\"", "x".repeat(61)).as_bytes()), Some(&b"ok"[..]));
        assert_eq!(name_in(br#""name":"unterminated"#), None);
        let t = tokens(br#""token":"xoxc-" "token":"xoxc-1-2" "token":"xoxp-3""#);
        assert_eq!(t, vec![(16, &b"xoxc-1-2"[..])]);
    }
}
