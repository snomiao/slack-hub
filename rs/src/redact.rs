//! ts/redact.ts: the secrets in a text, and the text with each one replaced
//! by `[redacted:<rule id>]`, for everything slack-hub writes to a scope's
//! inbox, outbox and sent files.
//!
//! The rules are gitleaks' (ts/vendor/gitleaks.toml), converted to
//! JavaScript regexes by `goToJs`, plus OWN_RULES (rs/src/gitleaks.rs). They are run
//! with ECMAScript semantics (rs/src/jsre.rs: regress, over UTF-16 code
//! units, no `u` flag), with the TypeScript's keyword prefilter, Shannon
//! entropy, allowlists (against the secret, the whole match or its line) and
//! stopwords; spans are in UTF-16 code units. tests/parity/redact.json holds
//! what bun finds in a corpus of texts, which `cargo test` compares against.
//!
//! What the binary cannot be sure of hands back: a regex regress does not
//! take, a lower case the table cannot answer (rs/src/js.rs), and a redacted
//! text that would hold half a surrogate pair.

use crate::config::HandBack;
use crate::gitleaks::{self, Pat, Rule};
use crate::jsre::{utf16, Re};
use crate::js;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

/// One secret: the rule that found it and its span, in UTF-16 code units.
#[derive(Debug, Clone, PartialEq)]
pub struct Hit {
    pub id: String,
    pub start: usize,
    pub end: usize,
}

/// What `redact` returns: the text and the ids of the rules that masked
/// something in it, each once, in the order of the text.
#[derive(Debug, PartialEq)]
pub struct Redacted {
    pub text: String,
    pub kinds: Vec<String>,
}

thread_local! {
    /// Each regex compiled once per run, by (source, flags).
    static COMPILED: RefCell<HashMap<(&'static str, &'static str), Rc<Re>>> = RefCell::new(HashMap::new());
}

fn compiled(p: &'static Pat) -> Result<Rc<Re>, HandBack> {
    let (source, flags) = (p.source.as_str(), p.flags.as_str());
    if let Some(re) = COMPILED.with(|c| c.borrow().get(&(source, flags)).cloned()) {
        return Ok(re);
    }
    let re = Rc::new(Re::new(source, flags).map_err(|_| HandBack)?);
    COMPILED.with(|c| c.borrow_mut().insert((source, flags), re.clone()));
    Ok(re)
}

/// The code units regress, without the `u` flag, matches otherwise than
/// JavaScript does under `i`: ı and ſ (whose upper case is ASCII) and the
/// Kelvin sign (whose case folding is), which JavaScript's Canonicalize keeps
/// apart from ASCII and regress lets match `i`, `s` and `k`. The rules'
/// regexes are ASCII but for a few caseless CJK literals (a unit test checks
/// it), so to them each of these is just some non-ASCII, caseless, non-word,
/// non-space character, like ÷: the regexes run over the text with these
/// replaced by ÷, one code unit for one, so every index stays.
fn probe(text: &[u16]) -> Vec<u16> {
    text.iter().map(|&u| if matches!(u, 0x131 | 0x17F | 0x212A) { 0xF7 } else { u }).collect()
}

/// `/\s/` (no `u` flag) on one code unit.
fn is_space(u: u16) -> bool {
    char::from_u32(u32::from(u)).is_some_and(js::is_space)
}

/// ts/redact.ts shannon: over the code points (`for … of`; half a pair on
/// its own), each probability its count over the UTF-16 length, summed in
/// the order the code points first appear.
fn shannon(s: &[u16]) -> f64 {
    let mut counts: Vec<(u32, u32)> = Vec::new();
    let mut at: HashMap<u32, usize> = HashMap::new();
    let mut i = 0;
    while i < s.len() {
        let c = s[i];
        let (cp, n) = if (0xD800..0xDC00).contains(&c) && s.get(i + 1).is_some_and(|d| (0xDC00..0xE000).contains(d)) {
            (0x10000 + ((u32::from(c) - 0xD800) << 10) + (u32::from(s[i + 1]) - 0xDC00), 2)
        } else {
            (u32::from(c), 1)
        };
        i += n;
        match at.get(&cp) {
            Some(&k) => counts[k].1 += 1,
            None => {
                at.insert(cp, counts.len());
                counts.push((cp, 1));
            }
        }
    }
    let len = s.len() as f64;
    let mut h = 0.0;
    for (_, n) in counts {
        let p = f64::from(n) / len;
        h -= p * p.log2();
    }
    h
}

/// `haystack.indexOf(needle, from)` in code units.
fn index_of(haystack: &[u16], needle: &[u16], from: usize) -> Option<usize> {
    if needle.is_empty() {
        return Some(from.min(haystack.len()));
    }
    (from..=haystack.len().checked_sub(needle.len())?).find(|&i| haystack[i..i + needle.len()] == *needle)
}

/// ts/redact.ts findKnown: every span of a value the caller knows is secret,
/// and of its JSON-string spelling, longest first; values shorter than 6
/// code units are left out.
fn find_known(text: &[u16], known: &[&str]) -> Vec<Hit> {
    let mut forms: Vec<Vec<u16>> = Vec::new();
    for v in known {
        let v16 = utf16(v);
        if v16.len() < 6 {
            continue;
        }
        let json = js::stringify(&serde_json::Value::String((*v).to_string()));
        let json16 = utf16(&json[1..json.len() - 1]);
        for f in [v16, json16] {
            if !forms.contains(&f) {
                forms.push(f);
            }
        }
    }
    // A stable sort, longest first.
    forms.sort_by_key(|f| std::cmp::Reverse(f.len()));
    let mut out = Vec::new();
    for f in &forms {
        let mut i = index_of(text, f, 0);
        while let Some(at) = i {
            out.push(Hit { id: "known-secret".into(), start: at, end: at + f.len() });
            i = index_of(text, f, at + f.len());
        }
    }
    out
}

/// What the TypeScript's `matchAll` gives for one match, as the rule reads it.
struct Found<'a> {
    rule: &'static Rule,
    text: &'a [u16],
    /// `text` as the regexes see it (`probe`).
    probe: &'a [u16],
    start: usize,
    end: usize,
    groups: Vec<Option<(usize, usize)>>,
}

impl Found<'_> {
    /// `m[i]`; `None` for a group that did not take part, or is not there.
    fn group(&self, i: usize) -> Option<&[u16]> {
        if i == 0 {
            return Some(&self.text[self.start..self.end]);
        }
        let (a, b) = (*self.groups.get(i - 1)?)?;
        Some(&self.text[a..b])
    }

    /// `group(i)` in `probe`, for a regex to test.
    fn probe_group(&self, i: usize) -> Option<&[u16]> {
        let (a, b) = if i == 0 { (self.start, self.end) } else { (*self.groups.get(i - 1)?)? };
        Some(&self.probe[a..b])
    }

    /// Whether the rule keeps this match as a secret, and its span.
    fn secret_span(&self) -> Result<Option<(usize, usize)>, HandBack> {
        let r = self.rule;
        // gitleaks' secret: the configured group, else the first that matched
        // (`!!g`: not an empty one), else the whole match.
        let gi = match r.group {
            Some(g) => Some(g),
            None => (1..=self.groups.len()).find(|&i| self.group(i).is_some_and(|g| !g.is_empty())),
        };
        let secret = match gi {
            Some(g) => self.group(g),
            None => self.group(0),
        };
        let Some(secret) = secret.filter(|s| !s.is_empty()) else { return Ok(None) };
        if r.entropy.is_some_and(|e| shannon(secret) < e) {
            return Ok(None);
        }
        let probe_secret = match gi {
            Some(g) => self.probe_group(g),
            None => self.probe_group(0),
        }
        .unwrap_or_default();
        for a in &r.allow {
            if compiled(a)?.exec(probe_secret, 0).is_some() {
                return Ok(None);
            }
        }
        for a in &r.allow_match {
            if compiled(a)?.exec(&self.probe[self.start..self.end], 0).is_some() {
                return Ok(None);
            }
        }
        if !r.allow_line.is_empty() {
            // `text.lastIndexOf("\n", m.index) + 1` to `text.indexOf("\n", end)`.
            let ls = self.text[..(self.start + 1).min(self.text.len())].iter().rposition(|&c| c == u16::from(b'\n')).map_or(0, |i| i + 1);
            let le = self.text[self.end..].iter().position(|&c| c == u16::from(b'\n')).map_or(self.text.len(), |i| self.end + i);
            // `slice(ls, le)` with `le < ls` (an empty match right after a
            // newline) is empty.
            let line = &self.probe[ls.min(le)..le];
            for a in &r.allow_line {
                if compiled(a)?.exec(line, 0).is_some() {
                    return Ok(None);
                }
            }
        }
        let stop = &r.stop;
        if !stop.is_empty() {
            let lower = js::to_lower_sigma(&String::from_utf16(secret).map_err(|_| HandBack)?).ok_or(HandBack)?;
            for s in stop {
                if lower.includes(s).ok_or(HandBack)? {
                    return Ok(None);
                }
            }
        }
        if let Some(g) = r.group {
            if let Some(Some(span)) = self.groups.get(g - 1) {
                return Ok(Some(*span));
            }
        }
        // gitleaks' patterns end (and some start) with a boundary that is
        // context, not secret: space, quote, `;`, `=`, `:`, `,`, a literal \n.
        let edge = |u: u16| is_space(u) || "'\"`;=:,".encode_utf16().any(|e| e == u);
        let t = self.text;
        let (mut a, mut b) = (self.start, self.end);
        while a < b && edge(t[a]) {
            a += 1;
        }
        loop {
            if b > a && edge(t[b - 1]) {
                b -= 1;
            } else if b >= a + 2 && t[b - 2] == u16::from(b'\\') && (t[b - 1] == u16::from(b'n') || t[b - 1] == u16::from(b'r')) {
                b -= 2;
            } else {
                break;
            }
        }
        Ok(Some((a, b)))
    }
}

/// ts/redact.ts findSecrets over the default rules: every secret span in
/// `text` (UTF-16 code units), the known values' first.
pub fn find_secrets(text: &[u16], known: &[&str]) -> Result<Vec<Hit>, HandBack> {
    let s = String::from_utf16(text).map_err(|_| HandBack)?;
    let lower = js::to_lower_sigma(&s).ok_or(HandBack)?;
    let mut out = if known.is_empty() { Vec::new() } else { find_known(text, known) };
    let probe = probe(text);
    for rule in gitleaks::rules().ok_or(HandBack)? {
        if !rule.keywords.is_empty() {
            let mut any = false;
            for k in &rule.keywords {
                if lower.includes(k).ok_or(HandBack)? {
                    any = true;
                    break;
                }
            }
            if !any {
                continue;
            }
        }
        let re = compiled(&rule.re)?;
        for m in re.all(&probe) {
            let found = Found { rule, text, probe: &probe, start: m.start, end: m.end, groups: m.groups };
            if let Some((start, end)) = found.secret_span()? {
                out.push(Hit { id: rule.id.clone(), start, end });
            }
        }
    }
    Ok(out)
}

/// ts/redact.ts redact: `text` with every secret replaced by
/// `[redacted:<rule id>]` (overlapping hits merge into one span, named by
/// the longest), as UTF-16 code units, and the rules that fired.
pub fn redact_utf16(text: &[u16], known: &[&str]) -> Result<(Vec<u16>, Vec<String>), HandBack> {
    let mut hits = find_secrets(text, known)?;
    if hits.is_empty() {
        return Ok((text.to_vec(), Vec::new()));
    }
    // `(a, b) => a.start - b.start || b.end - a.end`, a stable sort.
    hits.sort_by(|a, b| a.start.cmp(&b.start).then(b.end.cmp(&a.end)));
    let mut spans: Vec<Hit> = Vec::new();
    for h in hits {
        match spans.last_mut() {
            Some(last) if h.start < last.end => {
                if h.end - h.start > last.end - last.start {
                    last.id = h.id;
                }
                last.end = last.end.max(h.end);
            }
            _ => spans.push(h),
        }
    }
    let mut out = Vec::with_capacity(text.len());
    let mut at = 0;
    let mut kinds: Vec<String> = Vec::new();
    for s in &spans {
        out.extend_from_slice(&text[at.min(s.start)..s.start]);
        out.extend(utf16(&format!("[redacted:{}]", s.id)));
        at = s.end;
        if !kinds.contains(&s.id) {
            kinds.push(s.id.clone());
        }
    }
    out.extend_from_slice(&text[at.min(text.len())..]);
    Ok((out, kinds))
}

/// ts/redact.ts redact(text, { known }).
pub fn redact(text: &str, known: &[&str]) -> Result<Redacted, HandBack> {
    let (out, kinds) = redact_utf16(&utf16(text), known)?;
    // A span that ends inside a surrogate pair leaves half of it behind,
    // which the files the text goes to would spell in bun's own way.
    let text = String::from_utf16(&out).map_err(|_| HandBack)?;
    Ok(Redacted { text, kinds })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    /// Every regex of every rule.
    fn all_pats() -> Vec<&'static Pat> {
        gitleaks::rules().expect("rules").iter().flat_map(|r| std::iter::once(&r.re).chain(&r.allow).chain(&r.allow_match).chain(&r.allow_line)).collect()
    }

    #[test]
    fn every_rule_compiles() {
        let bad: Vec<String> = all_pats().into_iter().filter_map(|p| Re::new(&p.source, &p.flags).err().map(|e| format!("{}: {e}", p.source))).collect();
        assert!(bad.is_empty(), "{bad:#?}");
    }

    /// What `probe` relies on: the regexes are ASCII, but for escapes of
    /// caseless characters, and know no Unicode properties.
    #[test]
    fn regexes_are_ascii() {
        for p in all_pats() {
            let s = p.source.as_str();
            assert!(s.is_ascii() && !s.contains("\\p{") && !s.contains("\\P{"), "{s}");
            let b = s.as_bytes();
            for i in 0..b.len() {
                let esc = i == 0 || b[i - 1] != b'\\' || (i >= 2 && b[i - 2] == b'\\');
                if b[i] == b'\\' && esc && i + 1 < b.len() && (b[i + 1] == b'u' || b[i + 1] == b'x') {
                    let n = if b[i + 1] == b'u' { 4 } else { 2 };
                    let code = u32::from_str_radix(&s[i + 2..i + 2 + n], 16).expect("hex");
                    let c = char::from_u32(code).expect("a character");
                    assert!(code < 0x80 || (code >= 0x3000 && c.to_lowercase().eq([c]) && c.to_uppercase().eq([c])), "{s}: {c:?}");
                    assert!(code >= 0x80 || !c.is_ascii_alphabetic(), "{s}: {c:?}");
                }
            }
        }
    }

    #[test]
    fn folds_as_javascript_without_u() {
        // /secret/i does not match ſecret, nor /key/i Kelvin-sign-ey, nor /pin/i pın.
        for t in ["\u{17F}ecret = \"Uz0LIPIHya5isDUfBgeB\"", "\u{212A}ey=6gPRaE8PPSXnSIOs93bO", "p\u{131}n 123456"] {
            assert_eq!(find_secrets(&utf16(t), &[]).unwrap(), vec![], "{t}");
        }
    }

    /// A text of the corpus: the hex of its UTF-8.
    fn unhex(s: &str) -> Vec<u8> {
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).expect("hex")).collect()
    }

    fn text(v: &Value) -> String {
        String::from_utf8(unhex(v.as_str().expect("hex"))).expect("UTF-8")
    }

    /// Half a surrogate pair as the generator writes it.
    fn lone(u: &[u16]) -> String {
        let mut out = String::new();
        let mut i = 0;
        while i < u.len() {
            let c = u[i];
            if (0xD800..0xDC00).contains(&c) && u.get(i + 1).is_some_and(|d| (0xDC00..0xE000).contains(d)) {
                out.push_str(&String::from_utf16_lossy(&u[i..i + 2]));
                i += 2;
            } else if (0xD800..0xE000).contains(&c) {
                out.push_str(&format!("<lone:{c:x}>"));
                i += 1;
            } else {
                out.push(char::from_u32(u32::from(c)).unwrap_or('\u{FFFD}'));
                i += 1;
            }
        }
        out
    }

    /// tests/parity/redact.json: what bun's ts/redact.ts finds and makes of
    /// each text of the corpus (tests/parity/redact-corpus.ts).
    #[test]
    fn as_bun_finds_them() {
        let doc: Value = serde_json::from_str(include_str!("../../tests/parity/redact.json")).expect("redact.json");
        let records = doc["records"].as_array().expect("records");
        let mut wrong = Vec::new();
        let mut hits_seen = 0;
        for r in records {
            let t = text(&r["t"]);
            let known: Vec<String> = r["known"].as_array().map(|k| k.iter().map(text).collect()).unwrap_or_default();
            let known: Vec<&str> = known.iter().map(String::as_str).collect();
            let u = utf16(&t);
            let want_hits: Vec<(String, usize, usize)> = r["hits"]
                .as_array()
                .expect("hits")
                .iter()
                .map(|h| (h[0].as_str().unwrap().to_string(), h[1].as_u64().unwrap() as usize, h[2].as_u64().unwrap() as usize))
                .collect();
            hits_seen += want_hits.len();
            let got_hits: Vec<(String, usize, usize)> = match find_secrets(&u, &known) {
                Ok(h) => h.into_iter().map(|h| (h.id, h.start, h.end)).collect(),
                Err(HandBack) => {
                    wrong.push(format!("{t:?}: handed back"));
                    continue;
                }
            };
            if got_hits != want_hits {
                wrong.push(format!("{t:?}: hits {got_hits:?}, bun {want_hits:?}"));
                continue;
            }
            let (out, kinds) = redact_utf16(&u, &known).expect("redact");
            let want_out = text(&r["out"]);
            let want_kinds: Vec<String> = r["kinds"].as_array().expect("kinds").iter().map(|k| k.as_str().unwrap().to_string()).collect();
            if lone(&out) != want_out || kinds != want_kinds {
                wrong.push(format!("{t:?}: {:?} {kinds:?}, bun {want_out:?} {want_kinds:?}", lone(&out)));
            }
        }
        assert!(records.len() > 900 && hits_seen > 500, "a corpus this small proves little");
        assert!(wrong.is_empty(), "{} of {} differ:\n{}", wrong.len(), records.len(), wrong.join("\n"));
    }

    #[test]
    fn shapes() {
        assert_eq!(redact("plain prose", &[]).unwrap(), Redacted { text: "plain prose".into(), kinds: vec![] });
        let r = redact("see https://example.com/x?secret=secret&y=1", &[]).unwrap();
        assert_eq!(r.text, "see https://example.com/x?secret=[redacted:url-secret-param]&y=1");
        assert!((shannon(&utf16("aabb")) - 1.0).abs() < 1e-12);
        assert_eq!(index_of(&utf16("abcabc"), &utf16("bc"), 2), Some(4));
    }
}
