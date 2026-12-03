//! ts/urlGuard.ts: a bare URL glued to the text around it, which Slack's
//! autolinker either swallows into the link or does not link at all.
//! `guard_url_boundaries` refuses (or, allowed, warns about) such a message,
//! `fix_url_boundaries` wraps those URLs as `<url>` (`--fix-urls`), and
//! `linkify_rich_text` builds the rich_text elements drafts are posted with.
//!
//! The TypeScript indexes its strings by UTF-16 code unit and runs its
//! regexes without the `u` flag, so this works on code units too: a URL that
//! runs into an emoji stops at half of its surrogate pair, as there.

use serde_json::{json, Value};

const LT: u16 = b'<' as u16;
const GT: u16 = b'>' as u16;
const NL: u16 = b'\n' as u16;
const BACKSLASH: u16 = b'\\' as u16;
const BACKTICK: u16 = b'`' as u16;
const TILDE: u16 = b'~' as u16;
/// maskCode's filler.
const FILL: u16 = 0;

fn units(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

fn text(u: &[u16]) -> String {
    String::from_utf16_lossy(u)
}

fn is(c: Option<&u16>, b: u8) -> bool {
    c == Some(&u16::from(b))
}

/// `/[\t\n\v\f\r (*_~]/`: what may sit before a bare URL that still links.
fn safe_before(c: u16) -> bool {
    matches!(c, 0x09..=0x0D | 0x20 | 0x28 | 0x2A | 0x5F | 0x7E)
}

/// JavaScript's `\s` (without `u`): WhiteSpace and LineTerminator.
fn js_space(c: u16) -> bool {
    char::from_u32(u32::from(c)).is_some_and(crate::js::is_space)
}

/// `.` without the `s` flag: anything but a line terminator.
fn dot(c: u16) -> bool {
    !matches!(c, 0x0A | 0x0D | 0x2028 | 0x2029)
}

/// `/https?:\/\//i` at `at`: the length of the scheme and `//`.
fn scheme(s: &[u16], at: usize) -> Option<usize> {
    let lower = |i: usize| s.get(at + i).map(|&c| if (0x41..=0x5A).contains(&c) { c + 32 } else { c });
    if lower(0)? != u16::from(b'h') || lower(1)? != u16::from(b't') || lower(2)? != u16::from(b't') || lower(3)? != u16::from(b'p') {
        return None;
    }
    let n = if lower(4) == Some(u16::from(b's')) { 5 } else { 4 };
    (is(s.get(at + n), b':') && is(s.get(at + n + 1), b'/') && is(s.get(at + n + 2), b'/')).then_some(n + 3)
}

/// The length of one URL_TOKEN match at `at`, if one starts there:
/// `<https?:\/\/[^\s<>|]+(?:\|[^<>\r\n]*)?>` or `https?:\/\/[^\t\n\v\f\r <\x00]+`.
fn url_token_at(s: &[u16], at: usize) -> Option<usize> {
    if s[at] == LT {
        let n = scheme(s, at + 1)?;
        let mut j = at + 1 + n;
        let start = j;
        while j < s.len() && !js_space(s[j]) && s[j] != LT && s[j] != GT && s[j] != u16::from(b'|') {
            j += 1;
        }
        if j == start {
            return None;
        }
        if is(s.get(j), b'|') {
            let mut k = j + 1;
            while k < s.len() && !matches!(s[k], LT | GT | 0x0A | 0x0D) {
                k += 1;
            }
            if s.get(k) == Some(&GT) {
                return Some(k + 1 - at);
            }
        }
        return (s.get(j) == Some(&GT)).then(|| j + 1 - at);
    }
    let n = scheme(s, at)?;
    let mut j = at + n;
    while j < s.len() && !matches!(s[j], 0x09..=0x0D | 0x20 | LT | FILL) {
        j += 1;
    }
    (j > at + n).then_some(j - at)
}

/// `masked.matchAll(URL_TOKEN)`: (index, length) of each match.
fn url_tokens(s: &[u16]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < s.len() {
        match url_token_at(s, i) {
            Some(n) => {
                out.push((i, n));
                i += n;
            }
            None => i += 1,
        }
    }
    out
}

/// `/^ {0,3}(?:(`{3,})[^`\n]*|(~{3,})[^\n]*)(?=\n|$)/` at `i`: the length of
/// the opening fence line and its marker (char, run length).
fn fence_at(s: &[u16], i: usize) -> Option<(usize, u16, usize)> {
    let mut j = i;
    while j < s.len() && j - i < 3 && s[j] == u16::from(b' ') {
        j += 1;
    }
    let ch = *s.get(j)?;
    if ch != BACKTICK && ch != TILDE {
        return None;
    }
    let mut k = j;
    while k < s.len() && s[k] == ch {
        k += 1;
    }
    let run = k - j;
    if run < 3 {
        return None;
    }
    while k < s.len() && s[k] != NL {
        if ch == BACKTICK && s[k] == BACKTICK {
            return None;
        }
        k += 1;
    }
    Some((k - i, ch, run))
}

/// The closing fence after `from`: `\n {0,3}<marker>{n,}[ \t]*\r?(?=\n|$)`;
/// the index just past it.
fn fence_close(s: &[u16], from: usize, ch: u16, n: usize) -> Option<usize> {
    let mut at = from;
    while at < s.len() {
        if s[at] == NL {
            let mut j = at + 1;
            while j < s.len() && j - (at + 1) < 3 && s[j] == u16::from(b' ') {
                j += 1;
            }
            let mut k = j;
            while k < s.len() && s[k] == ch {
                k += 1;
            }
            if k - j >= n {
                while k < s.len() && (s[k] == u16::from(b' ') || s[k] == u16::from(b'\t')) {
                    k += 1;
                }
                if is(s.get(k), b'\r') {
                    k += 1;
                }
                if k == s.len() || s[k] == NL {
                    return Some(k);
                }
            }
        }
        at += 1;
    }
    None
}

/// `/^\n[ \t\r]*(?:\n|$)/` at `j`: a blank line, which ends a code span's paragraph.
fn blank_line_at(s: &[u16], j: usize) -> bool {
    let mut k = j + 1;
    while k < s.len() && matches!(s[k], 0x20 | 0x09 | 0x0D) {
        k += 1;
    }
    k == s.len() || s[k] == NL
}

/// `/^\[(?:\\.|[^\]\\\n])*\]\([^()\s]*\)/` at `i`: a markdown link's length.
fn link_at(s: &[u16], i: usize) -> Option<usize> {
    let mut j = i + 1;
    loop {
        match s.get(j) {
            Some(&BACKSLASH) if s.get(j + 1).is_some_and(|&c| dot(c)) => j += 2,
            Some(&c) if c != u16::from(b']') && c != BACKSLASH && c != NL => j += 1,
            _ => break,
        }
    }
    if !is(s.get(j), b']') || !is(s.get(j + 1), b'(') {
        return None;
    }
    let mut k = j + 2;
    while k < s.len() && s[k] != u16::from(b'(') && s[k] != u16::from(b')') && !js_space(s[k]) {
        k += 1;
    }
    is(s.get(k), b')').then(|| k + 1 - i)
}

/// maskCode: code spans, fences and `[label](url)` links blanked with
/// `\x00` (newlines kept), so indices still line up with the text.
fn mask_code(s: &[u16]) -> Vec<u16> {
    let mut out = s.to_vec();
    let blank = |out: &mut Vec<u16>, from: usize, to: usize| {
        for c in &mut out[from..to] {
            if *c != NL {
                *c = FILL;
            }
        }
    };
    let mut i = 0;
    while i < s.len() {
        let line_start = i == 0 || s[i - 1] == NL;
        if line_start {
            if let Some((len, ch, n)) = fence_at(s, i) {
                let end = fence_close(s, i + len, ch, n).unwrap_or(s.len());
                blank(&mut out, i, end);
                i = end;
                continue;
            }
        }
        let ch = s[i];
        if ch == BACKSLASH {
            i += 2;
            continue;
        }
        if ch == BACKTICK {
            let mut n = 0;
            while s.get(i + n) == Some(&BACKTICK) {
                n += 1;
            }
            let mut j = i + n;
            let mut end = None;
            while j < s.len() {
                if s[j] == NL && blank_line_at(s, j) {
                    break;
                }
                if s[j] != BACKTICK {
                    j += 1;
                    continue;
                }
                let mut r = 0;
                while s.get(j + r) == Some(&BACKTICK) {
                    r += 1;
                }
                if r == n {
                    end = Some(j + r);
                    break;
                }
                j += r;
            }
            match end {
                None => i += n,
                Some(e) => {
                    blank(&mut out, i, e);
                    i = e;
                }
            }
            continue;
        }
        if ch == u16::from(b'[') {
            if let Some(n) = link_at(s, i) {
                blank(&mut out, i, i + n);
                i += n;
                continue;
            }
        }
        i += 1;
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Side {
    Before,
    After,
    Trailing,
}

/// UrlBoundaryIssue.
#[derive(Clone, Debug, PartialEq)]
pub struct Issue {
    pub url: Vec<u16>,
    pub side: Side,
    pub ch: Vec<u16>,
}

fn count(s: &[u16], c: u8) -> usize {
    s.iter().filter(|&&x| x == u16::from(c)).count()
}

/// trailingChar: `.,:;!?` at the end, or a `)` with no `(` to match.
fn trailing_char(url: &[u16]) -> Option<u16> {
    let last = *url.last()?;
    if b".,:;!?".iter().any(|&b| u16::from(b) == last) {
        return Some(last);
    }
    (last == u16::from(b')') && count(url, b'(') < count(url, b')')).then_some(last)
}

/// urlBoundaryIssues. `markdown: false` masks nothing.
pub fn url_boundary_issues(t: &str, markdown: bool) -> Vec<Issue> {
    let s = units(t);
    let masked = if markdown { mask_code(&s) } else { s.clone() };
    let mut issues = Vec::new();
    for (at, n) in url_tokens(&masked) {
        let url = &masked[at..at + n];
        if url[0] == LT {
            continue;
        }
        let before = (at > 0).then(|| masked[at - 1]);
        if let Some(b) = before.filter(|&b| !safe_before(b)) {
            let _ = b;
            issues.push(Issue { url: url.to_vec(), side: Side::Before, ch: vec![s[at - 1]] });
        }
        if let Some(&c) = url.iter().find(|&&c| c > 0x7F || c == GT) {
            issues.push(Issue { url: url.to_vec(), side: Side::After, ch: vec![c] });
        } else if let Some(t) = trailing_char(url) {
            if !(t == u16::from(b')') && before == Some(u16::from(b'('))) {
                issues.push(Issue { url: url.to_vec(), side: Side::Trailing, ch: vec![t] });
            }
        }
    }
    issues
}

/// adjacentUrls: the URLs with an issue, each once.
#[allow(dead_code)]
pub fn adjacent_urls(t: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for i in url_boundary_issues(t, true) {
        let u = text(&i.url);
        if !out.contains(&u) {
            out.push(u);
        }
    }
    out
}

/// `JSON.stringify(string)`, lone surrogates as `\udXXX` escapes.
pub fn json_quote(u: &[u16]) -> String {
    let mut out = String::from("\"");
    let mut i = 0;
    while i < u.len() {
        let c = u[i];
        let pair = (0xD800..0xDC00).contains(&c) && u.get(i + 1).is_some_and(|d| (0xDC00..0xE000).contains(d));
        if pair {
            out.push_str(&String::from_utf16_lossy(&u[i..i + 2]));
            i += 2;
            continue;
        }
        match c {
            0x22 => out.push_str("\\\""),
            0x5C => out.push_str("\\\\"),
            0x08 => out.push_str("\\b"),
            0x0C => out.push_str("\\f"),
            0x0A => out.push_str("\\n"),
            0x0D => out.push_str("\\r"),
            0x09 => out.push_str("\\t"),
            c if c < 0x20 || (0xD800..0xE000).contains(&c) => out.push_str(&format!("\\u{c:04x}")),
            c => out.push(char::from_u32(u32::from(c)).unwrap_or('\u{FFFD}')),
        }
        i += 1;
    }
    out.push('"');
    out
}

/// `fixUrlBoundaries(`x ${url}`).slice(2)`: the form the guard suggests.
fn suggested(url: &[u16]) -> Vec<u16> {
    let mut s = units("x ");
    s.extend_from_slice(url);
    let fixed = fix_units(&s);
    fixed[2.min(fixed.len())..].to_vec()
}

/// guardUrlBoundaries(text, allow, warn, { sides, markdown }): a trailing
/// punctuation issue is only warned about; any other issue is the returned
/// error (the thrown Error's message), or, when `allow`, a warning.
pub fn guard_url_boundaries(t: &str, allow: bool, warn: &mut dyn FnMut(&str), sides: &[Side], markdown: bool) -> Result<(), String> {
    let all = url_boundary_issues(t, markdown);
    let trailing: Vec<&Issue> = all.iter().filter(|i| i.side == Side::Trailing && sides.contains(&Side::Trailing)).collect();
    if let Some(first) = trailing.first() {
        let list = trailing.iter().map(|i| format!("{} → {}", json_quote(&i.url), json_quote(&suggested(&i.url)))).collect::<Vec<_>>().join(", ");
        warn(&format!(
            "⚠ URL ends in punctuation Slack may take into the link: {list}. If the {} is not part of the URL, send the suggested form (or --fix-urls).",
            json_quote(&first.ch)
        ));
    }
    let issues: Vec<&Issue> = all.iter().filter(|i| i.side != Side::Trailing && sides.contains(&i.side)).collect();
    if issues.is_empty() {
        return Ok(());
    }
    let described = issues
        .iter()
        .map(|i| match i.side {
            Side::Before => format!("{} (glued to {} before it — Slack will NOT make it a link)", json_quote(&i.url), json_quote(&i.ch)),
            _ => format!(
                "{} (runs into {} after it; non-ASCII in a URL is OK only if intended, otherwise send {} or put an ASCII space after the URL)",
                json_quote(&i.url),
                json_quote(&i.ch),
                json_quote(&suggested(&i.url))
            ),
        })
        .collect::<Vec<_>>()
        .join(", ");
    let fixes = if issues.iter().any(|i| i.side == Side::Before) { "Put an ASCII space (or a newline) before the URL, " } else { "" };
    let message = format!(
        "Ambiguous URL boundary: {described}. {fixes}Put the URL on its own line, or wrap it as <url> / <url|label>. Use --fix-urls to wrap them, or --allow-url-adjacent to warn only."
    );
    if !allow {
        return Err(message);
    }
    warn(&format!("⚠ Warning: {message}"));
    Ok(())
}

/// Every side: what send, edit and the rest check.
pub const ALL_SIDES: [Side; 3] = [Side::Before, Side::After, Side::Trailing];

fn fix_units(s: &[u16]) -> Vec<u16> {
    let masked = mask_code(s);
    let mut out: Vec<u16> = Vec::new();
    let mut pos = 0;
    for (at, n) in url_tokens(&masked) {
        if masked[at] == LT {
            continue;
        }
        let mut url = &s[at..at + n];
        if let Some(cut) = url.iter().position(|&c| c > 0x7F || c == GT) {
            url = &url[..cut];
        }
        while trailing_char(url).is_some() {
            url = &url[..url.len() - 1];
        }
        let before = (at > 0).then(|| masked[at - 1]);
        let ambiguous = url.len() < n || before.is_some_and(|b| !safe_before(b));
        // `/^https?:\/\/./i`
        let linkable = scheme(url, 0).is_some_and(|k| url.get(k).is_some_and(|&c| dot(c)));
        if !ambiguous || !linkable {
            continue;
        }
        out.extend_from_slice(&s[pos..at]);
        out.push(LT);
        out.extend_from_slice(url);
        out.push(GT);
        pos = at + url.len();
    }
    out.extend_from_slice(&s[pos..]);
    out
}

/// fixUrlBoundaries (`--fix-urls`): each ambiguous bare URL as `<url>`, cut
/// at its first non-ASCII character or `>` and before trailing punctuation.
pub fn fix_url_boundaries(t: &str) -> String {
    text(&fix_units(&units(t)))
}

/// One element of a rich_text_section.
#[derive(Clone, Debug, PartialEq)]
pub enum RichText {
    Text(String),
    Link { url: String, text: Option<String> },
}

impl RichText {
    /// As the TypeScript's object literal stringifies it.
    #[allow(dead_code)]
    pub fn to_json(&self) -> Value {
        match self {
            RichText::Text(t) => json!({ "type": "text", "text": t }),
            RichText::Link { url, text: None } => json!({ "type": "link", "url": url }),
            RichText::Link { url, text: Some(t) } => json!({ "type": "link", "url": url, "text": t }),
        }
    }
}

/// linkifyRichText: the text as rich_text elements, every URL a `link`
/// (`<url|label>` keeps its label; a bare URL ends at whitespace, `<`, `>`
/// or non-ASCII, without trailing sentence punctuation).
#[allow(dead_code)]
pub fn linkify_rich_text(t: &str) -> Vec<RichText> {
    let s = units(t);
    let mut out: Vec<RichText> = Vec::new();
    let push_text = |out: &mut Vec<RichText>, u: &[u16]| {
        if u.is_empty() {
            return;
        }
        if let Some(RichText::Text(last)) = out.last_mut() {
            last.push_str(&text(u));
        } else {
            out.push(RichText::Text(text(u)));
        }
    };
    let bare = |c: u16| matches!(c, 0x21..=0x3B | 0x3D | 0x3F..=0x7E);
    let mut pos = 0;
    let mut i = 0;
    while i < s.len() {
        // Alternative 1: <(https?://[^\s<>|]+)(?:\|([^<>\r\n]*))?>
        if s[i] == LT {
            if let Some(k) = scheme(&s, i + 1) {
                let start = i + 1;
                let mut j = start + k;
                while j < s.len() && !js_space(s[j]) && s[j] != LT && s[j] != GT && s[j] != u16::from(b'|') {
                    j += 1;
                }
                if j > start + k {
                    let mut end = None;
                    let mut label = None;
                    if is(s.get(j), b'|') {
                        let mut l = j + 1;
                        while l < s.len() && !matches!(s[l], LT | GT | 0x0A | 0x0D) {
                            l += 1;
                        }
                        if s.get(l) == Some(&GT) {
                            end = Some(l + 1);
                            label = Some(&s[j + 1..l]);
                        }
                    }
                    if end.is_none() && s.get(j) == Some(&GT) {
                        end = Some(j + 1);
                    }
                    if let Some(e) = end {
                        push_text(&mut out, &s[pos..i]);
                        let url = text(&s[start..j]);
                        let label = label.filter(|l| !l.is_empty()).map(text);
                        out.push(RichText::Link { url, text: label });
                        pos = e;
                        i = e;
                        continue;
                    }
                }
            }
        }
        // Alternative 2: https?://[\x21-\x3b\x3d\x3f-\x7e]+
        if let Some(k) = scheme(&s, i) {
            let mut j = i + k;
            while j < s.len() && bare(s[j]) {
                j += 1;
            }
            if j > i + k {
                push_text(&mut out, &s[pos..i]);
                let mut url = &s[i..j];
                while url.last().is_some_and(|&c| b".,:;!?'\"*_~".iter().any(|&b| u16::from(b) == c))
                    || (url.last() == Some(&u16::from(b')')) && count(url, b'(') < count(url, b')'))
                {
                    url = &url[..url.len() - 1];
                }
                out.push(RichText::Link { url: text(url), text: None });
                pos = i + url.len();
                i = j;
                continue;
            }
        }
        i += 1;
    }
    push_text(&mut out, &s[pos..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn guard(t: &str, allow: bool) -> (Result<(), String>, Vec<String>) {
        let mut warned = Vec::new();
        let r = guard_url_boundaries(t, allow, &mut |m| warned.push(m.to_string()), &ALL_SIDES, true);
        (r, warned)
    }

    #[test]
    fn boundaries() {
        assert_eq!(guard("see https://x.example/a then", false), (Ok(()), vec![]));
        let (r, _) = guard("说明：https://x.example/内容", false);
        let e = r.unwrap_err();
        assert!(e.starts_with("Ambiguous URL boundary: \"https://x.example/内容\" (glued to \"：\" before it — Slack will NOT make it a link), \"https://x.example/内容\" (runs into \"内\" after it;"), "{e}");
        assert!(e.contains("otherwise send \"<https://x.example/>内容\""), "{e}");
        assert!(e.contains(". Put an ASCII space (or a newline) before the URL, Put the URL on its own line"), "{e}");
        let (r, w) = guard("(see https://x.example/a.)", false);
        assert_eq!(r, Ok(()));
        assert_eq!(w, vec!["⚠ URL ends in punctuation Slack may take into the link: \"https://x.example/a.)\" → \"<https://x.example/a>.)\". If the \")\" is not part of the URL, send the suggested form (or --fix-urls).".to_string()]);
        assert_eq!(guard("(https://x.example/a)", false), (Ok(()), vec![]));
        let (r, w) = guard("x:https://a.example", true);
        assert_eq!(r, Ok(()));
        assert!(w[0].starts_with("⚠ Warning: Ambiguous URL boundary"));
        // In code, or an explicit link: nothing to say.
        assert_eq!(guard("`a:https://x.example/内` and <https://y.example/内|y> [l](https://z.example)", false), (Ok(()), vec![]));
        assert_eq!(guard("```\na:https://x.example\n```\n", false), (Ok(()), vec![]));
        // An emoji right after: the URL stops at half of its surrogate pair.
        let issues = url_boundary_issues("https://x.example/😀", true);
        assert_eq!(issues[0].ch, vec![0xD83D]);
        assert_eq!(json_quote(&issues[0].ch), "\"\\ud83d\"");
        // `<…` that is not a whole link: the bare URL inside it is glued to `<`.
        assert_eq!(url_boundary_issues("<https://x.example/a b>", true)[0].side, Side::Before);
    }

    #[test]
    fn fixes() {
        assert_eq!(fix_url_boundaries("说明：https://x.example/内容"), "说明：<https://x.example/>内容");
        assert_eq!(fix_url_boundaries("see https://x.example/a then"), "see https://x.example/a then");
        assert_eq!(fix_url_boundaries("a:https://x.example/b."), "a:<https://x.example/b>.");
        assert_eq!(fix_url_boundaries("`a:https://x.example`"), "`a:https://x.example`");
    }

    #[test]
    fn rich_text() {
        let els = linkify_rich_text("a https://x.example/b. <https://y.example|Y> <https://z.example|> end");
        assert_eq!(
            els,
            vec![
                RichText::Text("a ".into()),
                RichText::Link { url: "https://x.example/b".into(), text: None },
                RichText::Text(". ".into()),
                RichText::Link { url: "https://y.example".into(), text: Some("Y".into()) },
                RichText::Text(" ".into()),
                RichText::Link { url: "https://z.example".into(), text: None },
                RichText::Text(" end".into()),
            ]
        );
    }
}
