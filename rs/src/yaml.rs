//! settings.yml as `Bun.YAML.parse` reads it (ts/scope.ts, ts/identity.ts).
//!
//! yaml-rust2 does the YAML 1.2 parsing; this module turns its events into
//! the value bun would build — plain scalars resolved by the core schema as
//! bun spells it, objects with JavaScript's key order and key strings — and
//! refuses (`Unproven`) whatever it has not been shown to read the same way:
//! anchors and aliases, tags, more than one document, directives, keys that
//! are not scalars, hexadecimal and octal numbers, infinities and NaN, numbers
//! too long to be sure of their rounding, control characters, and any input
//! either parser rejects (bun's message for a broken file is its own).
//!
//! tests/parity/settings-yaml.json holds what bun makes of each document of a
//! corpus; the test at the bottom checks this module against it, and
//! tests/parity/global.test.ts checks that bun still does.

use crate::js;
use yaml_rust2::parser::{Event, Parser};
use yaml_rust2::scanner::TScalarStyle;

/// A value `Bun.YAML.parse` returns.
#[derive(Clone, Debug, PartialEq)]
pub enum Js {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    Arr(Vec<Js>),
    Obj(Obj),
}

/// A plain JavaScript object: keys in insertion order; `entries` lists them
/// as `Object.entries` does.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Obj {
    items: Vec<(String, Js)>,
}

impl Obj {
    /// `o[key] = value`: a key already there keeps its place.
    pub fn set(&mut self, key: String, value: Js) {
        match self.items.iter_mut().find(|(k, _)| *k == key) {
            Some(slot) => slot.1 = value,
            None => self.items.push((key, value)),
        }
    }

    /// `o[key]`, own properties only.
    pub fn get(&self, key: &str) -> Option<&Js> {
        self.items.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }

    /// `Object.entries(o)`: array indices ascending, then the rest in insertion order.
    pub fn entries(&self) -> Vec<(&str, &Js)> {
        js_order(&self.items).into_iter().map(|(k, v)| (k.as_str(), v)).collect()
    }
}

/// Entries in the order a JavaScript object lists them.
pub fn js_order<T>(items: &[(String, T)]) -> Vec<&(String, T)> {
    let mut idx: Vec<&(String, T)> = items.iter().filter(|(k, _)| js::is_index_key(k)).collect();
    idx.sort_by_key(|(k, _)| k.parse::<u64>().unwrap_or(0));
    idx.extend(items.iter().filter(|(k, _)| !js::is_index_key(k)));
    idx
}

impl Js {
    /// `typeof v === "object" && v !== null`.
    pub fn is_object(&self) -> bool {
        matches!(self, Js::Arr(_) | Js::Obj(_))
    }

    /// `v.key` on a value that may be anything (undefined for non-objects and
    /// for keys it does not own).
    pub fn get(&self, key: &str) -> Option<&Js> {
        match self {
            Js::Obj(o) => o.get(key),
            Js::Arr(a) if js::is_index_key(key) => key.parse::<usize>().ok().and_then(|i| a.get(i)),
            _ => None,
        }
    }

    /// `Object.entries(v)` of an object or an array.
    pub fn entries(&self) -> Vec<(String, &Js)> {
        match self {
            Js::Obj(o) => o.entries().into_iter().map(|(k, v)| (k.to_string(), v)).collect(),
            Js::Arr(a) => a.iter().enumerate().map(|(i, v)| (i.to_string(), v)).collect(),
            _ => Vec::new(),
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Js::Str(s) => Some(s),
            _ => None,
        }
    }

    /// `String(v)` for a scalar: what a mapping key becomes.
    fn key_string(&self) -> String {
        match self {
            Js::Null => "null".into(),
            Js::Bool(b) => b.to_string(),
            Js::Num(n) => js::num_to_string(*n),
            Js::Str(s) => s.clone(),
            Js::Arr(_) | Js::Obj(_) => unreachable!("keys are scalars"),
        }
    }
}

/// bun may read this document differently, or fail on it with its own words.
#[derive(Debug, PartialEq)]
pub struct Unproven;

/// The raw text, before any parser sees it: control characters, a lone CR, a
/// BOM after the start, directives, and document markers other than one
/// leading `---` are not proven.
fn check_text(text: &str) -> Result<(), Unproven> {
    let body = text.strip_prefix('\u{FEFF}').unwrap_or(text);
    let bytes = body.as_bytes();
    for (i, c) in body.char_indices() {
        let ok = match c {
            '\t' | '\n' => true,
            '\r' => bytes.get(i + 1) == Some(&b'\n'),
            '\u{FEFF}' | '\u{85}' | '\u{2028}' | '\u{2029}' => false,
            c => !c.is_control(),
        };
        if !ok {
            return Err(Unproven);
        }
    }
    // bun refuses a tab in indentation; yaml-rust2 does not always.
    if body.split('\n').any(|line| line.trim_start_matches(' ').starts_with('\t')) {
        return Err(Unproven);
    }
    let mut content_seen = false;
    let mut marker_seen = false;
    for raw in body.split('\n') {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        let marker = |m: &str| line.strip_prefix(m).filter(|rest| rest.is_empty() || rest.starts_with([' ', '\t']));
        if line.starts_with('%') || marker("...").is_some() {
            return Err(Unproven);
        }
        if let Some(rest) = marker("---") {
            let rest = rest.trim_start_matches([' ', '\t']);
            if content_seen || marker_seen || !(rest.is_empty() || rest.starts_with('#')) {
                return Err(Unproven);
            }
            marker_seen = true;
            continue;
        }
        let t = line.trim_start_matches([' ', '\t']);
        if !t.is_empty() && !t.starts_with('#') {
            content_seen = true;
        }
    }
    Ok(())
}

/// A plain scalar, resolved as bun resolves it: YAML 1.2's core schema.
fn plain(s: &str) -> Result<Js, Unproven> {
    match s {
        "" | "~" | "null" | "Null" | "NULL" => return Ok(Js::Null),
        "true" | "True" | "TRUE" => return Ok(Js::Bool(true)),
        "false" | "False" | "FALSE" => return Ok(Js::Bool(false)),
        _ => {}
    }
    let unsigned = s.strip_prefix(['-', '+']).unwrap_or(s);
    // Hexadecimal and octal numbers (bun reads them signed too, and long ones
    // as strings), infinities and NaN.
    let radix = |prefix: &str, digit: fn(&u8) -> bool| unsigned.strip_prefix(prefix).is_some_and(|d| !d.is_empty() && d.as_bytes().iter().all(digit));
    if radix("0x", u8::is_ascii_hexdigit) || radix("0o", |b| (b'0'..=b'7').contains(b)) || matches!(unsigned, ".inf" | ".Inf" | ".INF") || matches!(s, ".nan" | ".NaN" | ".NAN") {
        return Err(Unproven);
    }
    if let Some(n) = number(unsigned) {
        let n = n?;
        return Ok(Js::Num(if s.starts_with('-') { -n } else { n }));
    }
    Ok(Js::Str(s.to_string()))
}

/// `[0-9]+`, or `(\.[0-9]+|[0-9]+(\.[0-9]*)?)([eE][-+]?[0-9]+)?`: `None` when
/// it is neither; `Unproven` for more digits than a double holds exactly or
/// an exponent far enough out to overflow.
fn number(s: &str) -> Option<Result<f64, Unproven>> {
    let all_digits = |t: &str| t.bytes().all(|b| b.is_ascii_digit());
    let (mantissa, exp) = match s.find(['e', 'E']) {
        Some(i) => (&s[..i], Some(&s[i + 1..])),
        None => (s, None),
    };
    let (int, frac) = match mantissa.split_once('.') {
        Some((a, b)) => (a, Some(b)),
        None => (mantissa, None),
    };
    if !all_digits(int) || !frac.is_none_or(all_digits) || (int.is_empty() && frac.is_none_or(str::is_empty)) {
        return None;
    }
    let exp = match exp {
        None => None,
        Some(e) => {
            let d = e.strip_prefix(['+', '-']).unwrap_or(e);
            if d.is_empty() || !all_digits(d) {
                return None;
            }
            Some((e.starts_with('-'), d))
        }
    };
    let significant = format!("{int}{}", frac.unwrap_or("")).trim_matches('0').len();
    let small_exp = exp.is_none_or(|(_, d)| d.len() <= 3 && d.parse::<u32>().is_ok_and(|e| e <= 200));
    if significant > 15 || !small_exp {
        return Some(Err(Unproven));
    }
    let frac = frac.filter(|f| !f.is_empty()).unwrap_or("0");
    let int = if int.is_empty() { "0" } else { int };
    let norm = match exp {
        Some((neg, d)) => format!("{int}.{frac}e{}{d}", if neg { "-" } else { "" }),
        None => format!("{int}.{frac}"),
    };
    Some(norm.parse::<f64>().map_err(|_| Unproven).and_then(|n| if n.is_finite() { Ok(n) } else { Err(Unproven) }))
}

enum Frame {
    Seq(Vec<Js>),
    Map(Obj, Option<String>),
}

/// A collection being read, and the line its `[` or `{` is on (block ones: none).
struct Open {
    frame: Frame,
    flow_line: Option<usize>,
}

/// `Bun.YAML.parse(text)`, or `Unproven`.
pub fn parse(text: &str) -> Result<Js, Unproven> {
    check_text(text)?;
    let body = text.strip_prefix('\u{FEFF}').unwrap_or(text);
    // Markers count characters.
    let chars: Vec<char> = body.chars().collect();
    let mut parser = Parser::new_from_str(body);
    let mut stack: Vec<Open> = Vec::new();
    let mut doc: Option<Js> = None;
    let mut documents = 0;
    loop {
        let (ev, mark) = parser.next_token().map_err(|_| Unproven)?;
        let in_key = matches!(stack.last(), Some(Open { frame: Frame::Map(_, None), .. }));
        let value = match ev {
            Event::StreamEnd => break,
            Event::StreamStart | Event::DocumentEnd | Event::Nothing => continue,
            Event::DocumentStart => {
                documents += 1;
                if documents > 1 {
                    return Err(Unproven);
                }
                continue;
            }
            Event::Alias(_) => return Err(Unproven),
            Event::Scalar(_, _, anchor, tag) | Event::SequenceStart(anchor, tag) | Event::MappingStart(anchor, tag) if anchor != 0 || tag.is_some() => {
                return Err(Unproven)
            }
            // A key that is a collection.
            Event::SequenceStart(..) | Event::MappingStart(..) if in_key => return Err(Unproven),
            Event::SequenceStart(..) | Event::MappingStart(..) => {
                let (frame, bracket) = match ev {
                    Event::SequenceStart(..) => (Frame::Seq(Vec::new()), '['),
                    _ => (Frame::Map(Obj::default(), None), '{'),
                };
                let flow_line = (chars.get(mark.index()) == Some(&bracket)).then(|| mark.line());
                stack.push(Open { frame, flow_line });
                continue;
            }
            Event::SequenceEnd | Event::MappingEnd => {
                let Some(open) = stack.pop() else { return Err(Unproven) };
                // bun fails on some flow collections that span lines.
                if open.flow_line.is_some_and(|line| line != mark.line()) {
                    return Err(Unproven);
                }
                match open.frame {
                    Frame::Seq(items) => Js::Arr(items),
                    Frame::Map(obj, None) => Js::Obj(obj),
                    Frame::Map(_, Some(_)) => return Err(Unproven),
                }
            }
            Event::Scalar(s, style, _, _) => {
                if let Some(Open { frame: Frame::Map(_, key @ None), .. }) = stack.last_mut() {
                    // An empty plain key (`: x`) is not proven.
                    if style == TScalarStyle::Plain && s.is_empty() {
                        return Err(Unproven);
                    }
                    let k = if style == TScalarStyle::Plain { plain(&s)?.key_string() } else { s };
                    *key = Some(k);
                    continue;
                }
                match style {
                    TScalarStyle::Plain => plain(&s)?,
                    // An empty block scalar: bun reads "", yaml-rust2 "\n".
                    TScalarStyle::Literal | TScalarStyle::Folded if s.bytes().all(|b| b == b'\n') => return Err(Unproven),
                    _ => Js::Str(s),
                }
            }
        };
        match stack.last_mut().map(|o| &mut o.frame) {
            Some(Frame::Seq(items)) => items.push(value),
            Some(Frame::Map(obj, key)) => {
                let k = key.take().ok_or(Unproven)?;
                obj.set(k, value);
            }
            None => {
                if doc.is_some() {
                    return Err(Unproven);
                }
                doc = Some(value);
            }
        }
    }
    if !stack.is_empty() {
        return Err(Unproven);
    }
    Ok(doc.unwrap_or(Js::Null))
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use serde_json::{json, Value};

    /// The corpus's encoding of a parsed value (tests/parity/settings-yaml.ts `enc`).
    pub fn enc(v: &Js) -> Value {
        match v {
            Js::Null => Value::Null,
            Js::Bool(b) => json!(b),
            Js::Num(n) => json!({ "$n": if *n == 0.0 && n.is_sign_negative() { "-0".to_string() } else { js::num_to_string(*n) } }),
            Js::Str(s) => json!(s),
            Js::Arr(a) => Value::Array(a.iter().map(enc).collect()),
            Js::Obj(o) => json!({ "$o": o.entries().into_iter().map(|(k, v)| json!([k, enc(v)])).collect::<Vec<_>>() }),
        }
    }

    pub fn corpus() -> Vec<Value> {
        let text = include_str!("../../tests/parity/settings-yaml.json");
        serde_json::from_str::<Value>(text).expect("the corpus is JSON")["cases"].as_array().expect("cases").clone()
    }

    /// Each document of the corpus: what bun made of it, or (`native: false`)
    /// a document this module must refuse.
    #[test]
    fn agrees_with_bun() {
        let mut failures = Vec::new();
        for c in corpus() {
            let yaml = c["yaml"].as_str().unwrap();
            let got = parse(yaml);
            // bun fails on it: the Rust must not read it either.
            let native = c["native"].as_bool().unwrap_or(true) && c["parse"].get("$error").is_none();
            match (native, &got) {
                (false, Err(Unproven)) => {}
                (false, Ok(v)) => failures.push(format!("{yaml:?}: expected a hand-back, got {}", enc(v))),
                (true, Err(Unproven)) => failures.push(format!("{yaml:?}: handed back; bun: {}", c["parse"])),
                (true, Ok(v)) if enc(v) != c["parse"] => failures.push(format!("{yaml:?}: {} != bun's {}", enc(v), c["parse"])),
                (true, Ok(_)) => {}
            }
        }
        assert!(failures.is_empty(), "{} disagreements:\n{}", failures.len(), failures.join("\n"));
    }

    #[test]
    fn numbers() {
        let n = |s: &str| plain(s).map(|v| enc(&v));
        assert_eq!(n("007"), Ok(json!({"$n": "7"})));
        assert_eq!(n("-0"), Ok(json!({"$n": "-0"})));
        assert_eq!(n("1.e3"), Ok(json!({"$n": "1000"})));
        assert_eq!(n(".5"), Ok(json!({"$n": "0.5"})));
        assert_eq!(n("+1E-5"), Ok(json!({"$n": "0.00001"})));
        assert_eq!(n("1_000"), Ok(json!("1_000")));
        assert_eq!(n(".e3"), Ok(json!(".e3")));
        assert_eq!(n("1234567890123456"), Err(Unproven));
        assert_eq!(n("1e999"), Err(Unproven));
        assert_eq!(n("0x10"), Err(Unproven));
    }
}
