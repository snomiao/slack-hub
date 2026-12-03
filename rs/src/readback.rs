//! ts/readback.ts: did Slack store what `pinlog set` sent? Slack rewrites a
//! message's text when it stores it (unicode emoji as `:shortcodes:`, `&`
//! `<` `>` as entities, a bare URL as `<url>`, a bare domain or e-mail as
//! `<http://d|d>` / `<mailto:a|a>`), so the two texts are compared
//! normalised (normText), piece by piece where a stored shortcode has no
//! rich_text element to map it back (storedAsSent), and the first place they
//! differ is named for the error line (firstDifference).
//!
//! JavaScript strings are UTF-16, and an emoji element's `unicode` may name
//! any code point (half a surrogate pair too), so the normalised texts are
//! kept as UTF-16 code units, as there; the regexes run through jsre.

use crate::jsre::{utf16, Re};
use crate::{js, urlguard};
use serde_json::Value;
use std::collections::HashMap;

/// A normalised text: UTF-16 code units, as JavaScript holds it.
pub type Units = Vec<u16>;

const EMOJI_SHORTCODE: &str = r":([a-z0-9_+'-]+):((?::skin-tone-[2-6]:)?)";
const SLACK_LINK: &str = r"<([A-Za-z][A-Za-z0-9+.-]*:[^|<>\s]*)(?:\|([^<>]*))?>";
const ENTITY: &str = r"&(amp|lt|gt);";
const VARIATION: &str = r"[\u{FE0E}\u{FE0F}]";
const SKIN_TONE: &str = r"[\u{1F3FB}-\u{1F3FF}]";

/// ts/readback.ts PIECE: a run of shortcodes, an emoji (keycap, flag, or
/// pictographs joined by ZWJ), or any one character.
fn piece_source() -> String {
    let sc = r":[a-z0-9_+'-]+:(?::skin-tone-[2-6]:)?";
    let base = r"\u{A9}\u{AE}\u{203C}\u{2049}\u{2122}\u{2139}\u{2190}-\u{21FF}\u{2300}-\u{23FF}\u{24C2}\u{25A0}-\u{27BF}\u{2900}-\u{297F}\u{2B00}-\u{2BFF}\u{3030}\u{303D}\u{3297}\u{3299}\u{1F000}-\u{1FAFF}";
    let pict = format!(r"[{base}][\u{{E0020}}-\u{{E007F}}]*");
    format!(r"(?<sc>{sc}(?:\u{{200D}}{sc})*)|(?<emoji>[0-9#*]\u{{20E3}}|[\u{{1F1E6}}-\u{{1F1FF}}]{{2}}|{pict}(?:\u{{200D}}{pict})*)|(?<char>[\s\S])")
}

struct Res {
    shortcode: Re,
    link: Re,
    entity: Re,
    variation: Re,
    skin_tone: Re,
    piece: Re,
}

thread_local! {
    static RES: Res = Res {
        shortcode: Re::new(EMOJI_SHORTCODE, "g").expect("EMOJI_SHORTCODE"),
        link: Re::new(SLACK_LINK, "g").expect("SLACK_LINK"),
        entity: Re::new(ENTITY, "g").expect("ENTITY"),
        variation: Re::new(VARIATION, "gu").expect("VARIATION"),
        skin_tone: Re::new(SKIN_TONE, "gu").expect("SKIN_TONE"),
        piece: Re::new(&piece_source(), "gu").expect("PIECE"),
    };
}

/// `s.replace(re, f)` for a global `re`, on code units.
fn replace(re: &Re, s: &[u16], mut f: impl FnMut(&crate::jsre::Match, &[u16]) -> Units) -> Units {
    let mut out = Vec::with_capacity(s.len());
    let mut last = 0;
    for m in re.all(s) {
        out.extend_from_slice(&s[last..m.start]);
        out.extend(f(&m, s));
        last = m.end;
    }
    out.extend_from_slice(&s[last..]);
    out
}

fn group(m: &crate::jsre::Match, s: &[u16], i: usize) -> Option<Units> {
    let (a, b) = if i == 0 { (m.start, m.end) } else { (*m.groups.get(i - 1)?)? };
    Some(s[a..b].to_vec())
}

/// `parseInt(h, 16)`.
fn parse_hex(h: &str) -> f64 {
    let t = h.trim_start_matches(js::is_space);
    let (neg, t) = match t.as_bytes().first() {
        Some(b'-') => (true, &t[1..]),
        Some(b'+') => (false, &t[1..]),
        _ => (false, t),
    };
    let t = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")).unwrap_or(t);
    let digits: Vec<u32> = t.chars().map_while(|c| c.to_digit(16)).collect();
    if digits.is_empty() {
        return f64::NAN;
    }
    let n = digits.iter().fold(0.0, |acc, &d| acc * 16.0 + f64::from(d));
    if neg {
        -n
    } else {
        n
    }
}

/// `String.fromCodePoint(n)`, `None` where it throws (a RangeError).
fn from_code_point(n: f64, out: &mut Units) -> Option<()> {
    if !(n.is_finite() && n.fract() == 0.0 && (0.0..=1_114_111.0).contains(&n)) {
        return None;
    }
    let cp = n as u32;
    if cp < 0x10000 {
        out.push(cp as u16);
    } else {
        let c = cp - 0x10000;
        out.push(0xD800 | (c >> 10) as u16);
        out.push(0xDC00 | (c & 0x3FF) as u16);
    }
    Some(())
}

/// emojiMap: `{shortcode name: emoji}` from the rich_text emoji elements of a
/// message's blocks, walked as the TypeScript walks them (a stack, at most
/// 100,000 values; a later element of a name wins).
pub fn emoji_map(blocks: Option<&Value>) -> HashMap<Units, Units> {
    let mut out = HashMap::new();
    let null = Value::Null;
    let mut stack: Vec<&Value> = vec![blocks.unwrap_or(&null)];
    let mut seen = 0;
    while !stack.is_empty() && {
        seen += 1;
        seen <= 100_000
    } {
        let Some(o) = stack.pop() else { break };
        match o {
            Value::Array(a) => stack.extend(a.iter()),
            Value::Object(m) => {
                if let (Some(Value::String(t)), Some(Value::String(name)), Some(Value::String(uni))) = (m.get("type"), m.get("name"), m.get("unicode")) {
                    if t == "emoji" {
                        let mut emoji = Vec::new();
                        if uni.split('-').filter(|h| !h.is_empty()).try_for_each(|h| from_code_point(parse_hex(h), &mut emoji)).is_some() {
                            let key = name.split("::").next().unwrap_or("");
                            out.insert(utf16(key), emoji);
                        }
                    }
                }
                stack.extend(js::key_order(m).into_iter().map(|k| &m[k.as_str()]));
            }
            _ => {}
        }
    }
    out
}

/// ts/readback.ts unlink: Slack's own `<url>` and `<http://d|d>` /
/// `<mailto:a|a>` wrappers undone; an explicit `<url|label>` kept.
fn unlink(all: &[u16], url: &[u16], label: Option<&[u16]>) -> Units {
    let Some(label) = label else { return url.to_vec() };
    for auto in ["http://", "mailto:"] {
        let a = utf16(auto);
        let head = &url[..a.len().min(url.len())];
        // `toLowerCase()` of anything but ASCII never gives these.
        if head.iter().all(|&u| u < 0x80) && head.iter().map(|&u| (u as u8).to_ascii_lowercase() as u16).eq(a.iter().copied()) && label == &url[a.len().min(url.len())..] {
            return label.to_vec();
        }
    }
    all.to_vec()
}

/// `text.normalize("NFC")`.
pub fn nfc(text: &str) -> String {
    icu_normalizer::ComposingNormalizerBorrowed::new_nfc().normalize(text).into_owned()
}

/// Whether `nfc` is the one bun gives for `text`: every code point is one
/// bun's Unicode assigns (rs/src/unicode.rs).
pub fn nfc_sure(text: &str) -> bool {
    text.chars().all(js::assigned)
}

fn is_space_unit(u: u16) -> bool {
    char::from_u32(u32::from(u)).is_some_and(js::is_space)
}

/// normText: NFC, Slack's links undone, entities decoded, shortcodes mapped
/// back through `names`, variation selectors and skin tones dropped, runs of
/// whitespace as one space.
pub fn norm_text(text: &str, names: &HashMap<Units, Units>) -> Units {
    RES.with(|r| {
        let s = utf16(&nfc(text));
        let s = replace(&r.link, &s, |m, s| {
            let all = group(m, s, 0).unwrap_or_default();
            let url = group(m, s, 1).unwrap_or_default();
            unlink(&all, &url, group(m, s, 2).as_deref())
        });
        let s = replace(&r.entity, &s, |m, s| {
            let e = group(m, s, 1).unwrap_or_default();
            utf16(match String::from_utf16_lossy(&e).as_str() {
                "amp" => "&",
                "lt" => "<",
                _ => ">",
            })
        });
        let s = replace(&r.shortcode, &s, |m, s| {
            let name = group(m, s, 1).unwrap_or_default();
            names.get(&name).cloned().unwrap_or_else(|| group(m, s, 0).unwrap_or_default())
        });
        let s = replace(&r.variation, &s, |_, _| Vec::new());
        let s = replace(&r.skin_tone, &s, |_, _| Vec::new());
        let words: Vec<&[u16]> = s.split(|&u| is_space_unit(u)).filter(|w| !w.is_empty()).collect();
        words.join(&[0x20u16][..])
    })
}

/// ts/readback.ts tokens: the PIECE matches, each as its kind and text.
fn tokens(s: &[u16]) -> Vec<(u8, Units)> {
    RES.with(|r| {
        r.piece
            .all(s)
            .iter()
            .map(|m| {
                let kind = (1..=3).find(|&i| m.groups.get(i - 1).is_some_and(Option::is_some)).unwrap_or(3) as u8;
                (kind, group(m, s, kind as usize).unwrap_or_default())
            })
            .collect()
    })
}

const SC: u8 = 1;
const EMOJI: u8 = 2;

/// storedAsSent: does the stored message (its text and rich_text blocks)
/// carry `sent`?
pub fn stored_as_sent(sent: &str, msg: &Value) -> bool {
    let names = emoji_map(msg.get("blocks"));
    let a = norm_text(sent, &names);
    let b = norm_text(msg.get("text").and_then(Value::as_str).unwrap_or(""), &names);
    if a == b {
        return true;
    }
    // A shortcode no rich_text element maps back may stand for exactly one
    // emoji that was sent; every other piece must be equal.
    if RES.with(|r| r.shortcode.exec(&b, 0).is_none()) {
        return false;
    }
    let ta = tokens(&a);
    let tb = tokens(&b);
    ta.len() == tb.len() && ta.iter().zip(&tb).all(|((ka, va), (kb, vb))| va == vb || (*kb == SC && *ka == EMOJI))
}

/// firstDifference: where two normalised texts first differ, for the error
/// line (indices and slices in code units, as there).
pub fn first_difference(sent: &[u16], stored: &[u16]) -> String {
    let mut i = 0;
    while i < sent.len() && i < stored.len() && sent[i] == stored[i] {
        i += 1;
    }
    let lo = i.saturating_sub(10);
    let cut = |s: &[u16]| urlguard::json_quote(&s[lo.min(s.len())..(i + 30).min(s.len())]);
    format!("char {i}: sent {}, stored {}", cut(sent), cut(stored))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn blocks(els: &[(&str, &str, Option<u8>)]) -> Value {
        let mut e = vec![json!({ "type": "text", "text": "…" })];
        for (name, unicode, tone) in els {
            let mut el = json!({ "type": "emoji", "name": name, "unicode": unicode });
            if let Some(t) = tone {
                el["skin_tone"] = json!(t);
            }
            e.push(el);
        }
        json!([{ "type": "rich_text", "block_id": "x", "elements": [{ "type": "rich_text_section", "elements": e }] }])
    }

    fn msg(stored: &str, blk: Option<Value>) -> Value {
        match blk {
            Some(b) => json!({ "text": stored, "blocks": b }),
            None => json!({ "text": stored }),
        }
    }

    // tests/readback.test.ts, case by case.
    #[test]
    fn real_shapes_match() {
        let compass = ("compass", "1f9ed", None);
        let one = ("one", "0031-fe0f-20e3", None);
        let card = ("card_file_box", "1f5c3-fe0f", None);
        let at = "@";
        let cases: Vec<(&str, String, String, Option<Value>)> = vec![
            ("compass", "[arch] 🧭 status".into(), "[arch] :compass: status".into(), Some(blocks(&[compass]))),
            ("compass fallback", "[arch] 🧭 status".into(), "[arch] :compass: status".into(), None),
            ("vs16", "🗃️ sf".into(), ":card_file_box: sf".into(), Some(blocks(&[card]))),
            ("no vs16", "🗃 sf".into(), ":card_file_box: sf".into(), Some(blocks(&[card]))),
            ("keycap", "1️⃣ first".into(), ":one: first".into(), Some(blocks(&[one]))),
            ("keycap no vs16", "1⃣ first".into(), ":one: first".into(), Some(blocks(&[one]))),
            ("tone field", "👍🏽 ok".into(), ":+1::skin-tone-4: ok".into(), Some(blocks(&[("+1", "1f44d-1f3fd", Some(4))]))),
            ("tone name", "👍🏽 ok".into(), ":+1::skin-tone-4: ok".into(), Some(blocks(&[("+1::skin-tone-4", "1f44d-1f3fd", None)]))),
            ("tone unicode without", "👍🏽 ok".into(), ":+1::skin-tone-4: ok".into(), Some(blocks(&[("+1", "1f44d", Some(4))]))),
            ("tone fallback", "👍🏽 ok".into(), ":+1::skin-tone-4: ok".into(), None),
            ("zwj", "🧑‍💻 dev".into(), ":technologist: dev".into(), Some(blocks(&[("technologist", "1f9d1-200d-1f4bb", None)]))),
            ("zwj tone", "🧑🏽‍💻 dev".into(), ":technologist::skin-tone-4: dev".into(), Some(blocks(&[("technologist", "1f9d1-1f3fd-200d-1f4bb", Some(4))]))),
            ("family", "👨‍👩‍👧 home".into(), ":man-woman-girl: home".into(), None),
            ("parts", "👨‍👩 x".into(), ":man:\u{200D}:woman: x".into(), None),
            ("amp", "R&D & ops".into(), "R&amp;D &amp; ops".into(), None),
            ("lt gt", "reply <thread_ts> -> ok".into(), "reply &lt;thread_ts&gt; -&gt; ok".into(), None),
            ("url", "PR https://github.com/acme/repo/pull/78 merged".into(), "PR <https://github.com/acme/repo/pull/78> merged".into(), None),
            ("url amp", "see https://x.example/a?b=1&c=2".into(), "see <https://x.example/a?b=1&amp;c=2>".into(), None),
            ("explicit", "<https://x.example/p|plan>".into(), "<https://x.example/p|plan>".into(), None),
            ("domain", "see README.md".into(), "see <http://README.md|README.md>".into(), None),
            ("mail", format!("mail a{at}b.example"), format!("mail <mailto:a{at}b.example|a{at}b.example>"), None),
            ("space", "a  b\n\nc ".into(), "a b\nc".into(), None),
            ("literal time", "10:30: 🧭 go".into(), "10:30: :compass: go".into(), Some(blocks(&[compass]))),
            ("literal time fallback", "10:30: 🧭 go".into(), "10:30: :compass: go".into(), None),
            ("explicit http", "<http://a.example|a.example>".into(), "<http://a.example|a.example>".into(), None),
            ("explicit https bare label", "<https://a.example/x|a.example/x>".into(), "<https://a.example/x|a.example/x>".into(), None),
            ("mailto label", format!("<mailto:a{at}b.example|Contact>"), format!("<mailto:a{at}b.example|Contact>"), None),
            ("flag", "🇯🇵 jp".into(), ":flag-jp: jp".into(), None),
            ("adjacent", "🔴🧭 go".into(), ":red_circle::compass: go".into(), Some(blocks(&[("red_circle", "1f534", None)]))),
            ("by hand", "[arch] :compass: ok".into(), "[arch] :compass: ok".into(), Some(blocks(&[compass]))),
            (
                "board",
                "[arch] 🧭 *arch* — web#78 merged & deployed\n次: https://x.example/z (1️⃣ review)".into(),
                "[arch] :compass: *arch* — web#78 merged &amp; deployed\n次: <https://x.example/z> (:one: review)".into(),
                Some(blocks(&[compass, one])),
            ),
        ];
        for (name, sent, stored, blk) in cases {
            assert!(stored_as_sent(&sent, &msg(&stored, blk)), "{name}");
        }
    }

    #[test]
    fn real_differences_do_not() {
        let compass = ("compass", "1f9ed", None);
        let red = ("red_circle", "1f534", None);
        let at = "@";
        let cases: Vec<(&str, String, String, Option<Value>)> = vec![
            ("words", "[arch] status: building".into(), "[arch] status: done".into(), None),
            ("emoji only", "🟢 API".into(), ":red_circle: API".into(), Some(blocks(&[red]))),
            ("old text", "[arch] 🧭 step 2".into(), "[arch] :compass: step 1".into(), Some(blocks(&[compass]))),
            ("old text fallback", "[arch] 🧭 step 2".into(), "[arch] :compass: step 1".into(), None),
            ("url", "https://a.example/1".into(), "<https://a.example/2>".into(), None),
            ("label", "<https://a.example/1|board>".into(), "<https://a.example/2|board>".into(), None),
            ("cut", "[arch] a b c".into(), "[arch] a b".into(), None),
            ("empty", "[arch] x".into(), "".into(), None),
            ("literal hides", "10:30: 🟢 API".into(), "10:30: :red_circle: API".into(), Some(blocks(&[red]))),
            ("https vs http", "<https://a.example|a.example>".into(), "<http://a.example|a.example>".into(), None),
            ("http vs https", "<http://a.example|a.example>".into(), "<https://a.example|a.example>".into(), None),
            ("mapped next to unmapped", "🟢 a :30: 🧭".into(), ":red_circle: a :30: :compass:".into(), Some(blocks(&[red]))),
            ("time differs", "10:30: 🧭 go".into(), "10:45: :compass: go".into(), None),
            ("run missing", "🧭 a 🧭".into(), ":compass: a".into(), None),
            ("mailto", format!("<mailto:a{at}b.example|Contact>"), format!("<mailto:c{at}b.example|Contact>"), None),
            ("adjacent time", "10:30:🟢 API".into(), "10:30::red_circle: API".into(), Some(blocks(&[red]))),
            ("adjacent red mapped", "🟢🧭".into(), ":red_circle::compass:".into(), Some(blocks(&[red]))),
            ("slash", "<http://a.example/x|a.example/x>".into(), "<http://a.example/x/|a.example/x>".into(), None),
            ("two for one", "🧭 x".into(), ":compass::compass: x".into(), None),
            ("char", "x y".into(), ":compass: y".into(), None),
        ];
        for (name, sent, stored, blk) in cases {
            assert!(!stored_as_sent(&sent, &msg(&stored, blk)), "{name}");
        }
    }

    #[test]
    fn differences_and_maps() {
        assert_eq!(first_difference(&utf16("abc"), &utf16("abd")), "char 2: sent \"abc\", stored \"abd\"");
        let long = utf16(&"x".repeat(50));
        let mut other = long.clone();
        other[20] = u16::from(b'y');
        assert_eq!(first_difference(&long, &other), format!("char 20: sent \"{}\", stored \"{}y{}\"", "x".repeat(40), "x".repeat(10), "x".repeat(29)));
        // Half a surrogate pair is written as its escape.
        assert_eq!(first_difference(&utf16("a😀"), &utf16("a😁")), "char 2: sent \"a😀\", stored \"a😁\"");
        assert_eq!(first_difference(&utf16("xx😀012345678a"), &utf16("xx😀012345678b")), "char 13: sent \"\\ude00012345678a\", stored \"\\ude00012345678b\"");
        assert_eq!(parse_hex(" 0x1F"), 31.0);
        assert_eq!(parse_hex("12zz"), 18.0);
        assert!(parse_hex("zz").is_nan());
        let m = emoji_map(Some(&json!([{ "type": "emoji", "name": "a", "unicode": "zz" }, { "type": "emoji", "name": "b::skin-tone-2", "unicode": "-41--42-" }])));
        assert_eq!(m.get(&utf16("a")), None);
        assert_eq!(m.get(&utf16("b")), Some(&utf16("AB")));
        // The stack pops the last element first: the first one wins.
        let m = emoji_map(Some(&json!([{ "type": "emoji", "name": "a", "unicode": "41" }, { "type": "emoji", "name": "a", "unicode": "42" }])));
        assert_eq!(m.get(&utf16("a")), Some(&utf16("A")));
    }
}
