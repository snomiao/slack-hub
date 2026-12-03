//! settings.yml as `Bun.YAML.parse` reads it (ts/scope.ts, ts/identity.ts),
//! and every YAML file slack-hub writes as `Bun.YAML.stringify` writes it
//! (`stringify`, below `parse`).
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
//! corpus, and tests/parity/yaml-stringify.json what bun writes for each value
//! of another; the tests at the bottom check this module against both, and
//! tests/parity/global.test.ts and scope.test.ts check that bun still does.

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

    /// `o[key]`, to change in place.
    pub fn get_mut(&mut self, key: &str) -> Option<&mut Js> {
        self.items.iter_mut().find(|(k, _)| k == key).map(|(_, v)| v)
    }

    /// `delete o[key]`.
    pub fn remove(&mut self, key: &str) {
        self.items.retain(|(k, _)| k != key);
    }

    /// `Object.keys(o).length === 0`.
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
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

    /// `String(v)`, as a template literal writes a value: an array joins its
    /// items with `,` (null as nothing), an object is `[object Object]`.
    pub fn js_string(&self) -> String {
        match self {
            Js::Arr(a) => a.iter().map(|v| if *v == Js::Null { String::new() } else { v.js_string() }).collect::<Vec<_>>().join(","),
            Js::Obj(_) => "[object Object]".into(),
            scalar => scalar.key_string(),
        }
    }

    /// A JSON value as the JavaScript value it stands for (a yargs argv
    /// value, say).
    pub fn from_json(v: &serde_json::Value) -> Js {
        use serde_json::Value;
        match v {
            Value::Null => Js::Null,
            Value::Bool(b) => Js::Bool(*b),
            Value::Number(n) => Js::Num(n.as_f64().unwrap_or(f64::NAN)),
            Value::String(s) => Js::Str(s.clone()),
            Value::Array(a) => Js::Arr(a.iter().map(Js::from_json).collect()),
            Value::Object(m) => {
                let mut o = Obj::default();
                for (k, v) in m {
                    o.set(k.clone(), Js::from_json(v));
                }
                Js::Obj(o)
            }
        }
    }

    /// `JSON.stringify(v)`: compact, keys in `Object.keys` order, a number
    /// as JavaScript writes it (NaN and the infinities as `null`).
    pub fn to_json(&self) -> String {
        let mut out = String::new();
        self.write_json(&mut out);
        out
    }

    fn write_json(&self, out: &mut String) {
        match self {
            Js::Null => out.push_str("null"),
            Js::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            Js::Num(n) if n.is_finite() => out.push_str(&js::num_to_string(*n)),
            Js::Num(_) => out.push_str("null"),
            Js::Str(s) => json_quote(out, s),
            Js::Arr(a) => {
                out.push('[');
                for (i, v) in a.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    v.write_json(out);
                }
                out.push(']');
            }
            Js::Obj(o) => {
                out.push('{');
                for (i, (k, v)) in o.entries().into_iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    json_quote(out, k);
                    out.push(':');
                    v.write_json(out);
                }
                out.push('}');
            }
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

/// JSON.stringify's QuoteJSONString (a Rust string has no lone surrogates).
fn json_quote(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{8}' => out.push_str("\\b"),
            '\u{C}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

// ─────────────────────────────── the emitter ───────────────────────────────
//
// `Bun.YAML.stringify(value, null, 2)` as bun 1.4.0 writes it
// (src/runtime/api/YAMLObject.rs, Stringifier with a space of 2): block style;
// an object's or array's value starts on the next line, so a key line ends in
// `: ` with the space; strings plain unless `string_needs_quotes`, then
// double-quoted with YAML escapes. The values written here are trees (no
// object twice), so bun's anchors and aliases never come up.
//
// tests/parity/yaml-stringify.json proves it on a corpus (the shapes slack-hub
// writes, a sweep of the quoting rules, a seeded fuzz, and every settings
// document of the reader's corpus written back). One thing bun does that a
// `Js` cannot ask for: a zero JavaScriptCore holds as a double (read from an
// array of doubles, say) is written `+0`. A zero from YAML.parse or from
// integer arithmetic, the only zeros slack-hub writes, is an int32: `0`.

/// `Bun.YAML.stringify(v, null, 2)`.
pub fn stringify(v: &Js) -> String {
    let mut e = Emitter { out: String::new(), indent: 0 };
    e.value(v);
    e.out
}

struct Emitter {
    out: String,
    /// Levels of two spaces.
    indent: usize,
}

impl Emitter {
    fn newline(&mut self) {
        self.out.push('\n');
        for _ in 0..self.indent * 2 {
            self.out.push(' ');
        }
    }

    fn value(&mut self, v: &Js) {
        match v {
            Js::Null => self.out.push_str("null"),
            Js::Bool(b) => self.out.push_str(if *b { "true" } else { "false" }),
            Js::Num(n) => self.out.push_str(&yaml_number(*n)),
            Js::Str(s) => self.string(s),
            Js::Arr(a) if a.is_empty() => self.out.push_str("[]"),
            Js::Arr(a) => {
                for (i, item) in a.iter().enumerate() {
                    if i > 0 {
                        self.newline();
                    }
                    self.out.push_str("- ");
                    self.indent += 1;
                    self.value(item);
                    self.indent -= 1;
                }
            }
            Js::Obj(o) if o.is_empty() => self.out.push_str("{}"),
            Js::Obj(o) => {
                for (i, (k, item)) in o.entries().into_iter().enumerate() {
                    if i > 0 {
                        self.newline();
                    }
                    self.string(k);
                    self.out.push_str(": ");
                    self.indent += 1;
                    if item.is_object() {
                        self.newline();
                    }
                    self.value(item);
                    self.indent -= 1;
                }
            }
        }
    }

    fn string(&mut self, s: &str) {
        if !needs_quotes(s) {
            self.out.push_str(s);
            return;
        }
        self.out.push('"');
        for c in s.chars() {
            let esc = match c {
                '\0' => "\\0",
                '\u{7}' => "\\a",
                '\u{8}' => "\\b",
                '\t' => "\\t",
                '\n' => "\\n",
                '\u{B}' => "\\v",
                '\u{C}' => "\\f",
                '\r' => "\\r",
                '\u{1B}' => "\\e",
                '"' => "\\\"",
                '\\' => "\\\\",
                '\u{85}' => "\\N",
                '\u{A0}' => "\\_",
                '\u{2028}' => "\\L",
                '\u{2029}' => "\\P",
                c if (c as u32) < 0x20 || c == '\u{7F}' => {
                    self.out.push_str(&format!("\\x{:02x}", c as u32));
                    continue;
                }
                c => {
                    self.out.push(c);
                    continue;
                }
            };
            self.out.push_str(esc);
        }
        self.out.push('"');
    }
}

/// A number as the Stringifier writes it: an int32 in decimal, the rest as
/// JavaScript writes a double, with YAML's names for the special values.
fn yaml_number(n: f64) -> String {
    let int32 = n.fract() == 0.0 && (f64::from(i32::MIN)..=f64::from(i32::MAX)).contains(&n) && !(n == 0.0 && n.is_sign_negative());
    if int32 {
        return (n as i32).to_string();
    }
    if n.is_nan() {
        ".nan".into()
    } else if n.is_infinite() {
        if n > 0.0 { ".inf" } else { "-.inf" }.into()
    } else if n == 0.0 {
        // -0: +0 is an int32.
        "-0".into()
    } else {
        js::num_to_string(n)
    }
}

/// bun's `string_needs_quotes`, over the UTF-16 code units it looks at.
fn needs_quotes(s: &str) -> bool {
    let u: Vec<u16> = s.encode_utf16().collect();
    let Some(&last) = u.last() else { return true };
    let at = |i: usize| u.get(i).copied().unwrap_or(0);
    let is = |c: u16, set: &[u8]| c < 0x80 && set.contains(&(c as u8));
    if is(last, b" \t\n\r:") {
        return true;
    }
    if is(u[0], b"&*?|-<>!%@:,[]{}#'\"` \t\n\r") {
        return true;
    }
    const KEYWORDS: &[&str] = &[
        "true", "True", "TRUE", "false", "False", "FALSE", "yes", "Yes", "YES", "no", "No", "NO", "on", "On", "ON", "off", "Off", "OFF",
        "n", "N", "y", "Y", "null", "Null", "NULL", "~", ".inf", ".Inf", ".INF", ".nan", ".NaN", ".NAN",
    ];
    if KEYWORDS.contains(&s) {
        return true;
    }
    // `---` or `...`, then the end or a blank or flow indicator.
    let marker = |i: usize, c: u16| i + 2 < u.len() && at(i + 1) == c && at(i + 2) == c && (i + 3 >= u.len() || is(at(i + 3), b" \t\r\n[]{},"));
    for (i, &c) in u.iter().enumerate() {
        match c {
            0x7B | 0x7D | 0x5B | 0x5D | 0x2C | 0x23 | 0x60 | 0x27 => return true,
            0x3A if is(at(i + 1), b" \t\n\r") && i + 1 < u.len() => return true,
            0x2D | 0x2E if marker(i, c) => return true,
            0x2D | 0x2E | 0x2B | 0x30..=0x39 if i == 0 && is_number(&u) => return true,
            0x00..=0x1F | 0x22 | 0x7F | 0x85 | 0xA0 | 0x2028 | 0x2029 => return true,
            _ => {}
        }
    }
    false
}

/// bun's `string_is_number`: would YAML.parse read this back as a number?
/// (It errs on the side of yes.)
fn is_number(u: &[u16]) -> bool {
    let len = u.len();
    let mut i = 0;
    if matches!(u[0], 0x2B | 0x2D) {
        i = 1;
        if i >= len {
            return false;
        }
        // `+.inf`, `-.Inf`, `-.INF…`.
        if u[i] == 0x2E && i + 4 <= len {
            let inf: [u16; 3] = [u[i + 1], u[i + 2], u[i + 3]];
            if [*b"inf", *b"Inf", *b"INF"].iter().any(|w| w.iter().map(|&b| u16::from(b)).eq(inf)) {
                return true;
            }
        }
    }
    #[derive(PartialEq)]
    enum Base {
        Dec,
        Hex,
        Oct,
    }
    let mut base = Base::Dec;
    if i + 1 < len && u[i] == 0x30 {
        match u[i + 1] {
            0x78 | 0x58 => {
                base = Base::Hex;
                i += 2;
                if i >= len {
                    return false;
                }
            }
            0x6F | 0x4F => {
                base = Base::Oct;
                i += 2;
                if i >= len {
                    return false;
                }
            }
            _ => {}
        }
    }
    let (mut dot, mut exp, mut minus) = (false, false, false);
    for &c in &u[i..] {
        match c {
            0x30..=0x39 => {}
            0x61..=0x64 | 0x66 | 0x41..=0x44 | 0x46 if base != Base::Hex => return false,
            0x61..=0x64 | 0x66 | 0x41..=0x44 | 0x46 => {}
            0x65 | 0x45 if base == Base::Dec => {
                if exp {
                    return false;
                }
                exp = true;
            }
            0x65 | 0x45 => {}
            0x2E if dot || base != Base::Dec => return false,
            0x2E => dot = true,
            0x2B if base == Base::Hex => return false,
            0x2B => {}
            0x2D if minus => return false,
            0x2D => minus = true,
            _ => return false,
        }
    }
    true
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

    /// A value of the corpus encoding back (`$n` numbers, `$o` objects).
    pub fn dec(v: &Value) -> Js {
        match v {
            Value::Null => Js::Null,
            Value::Bool(b) => Js::Bool(*b),
            Value::String(s) => Js::Str(s.clone()),
            Value::Array(a) => Js::Arr(a.iter().map(dec).collect()),
            Value::Object(o) if o.contains_key("$n") => Js::Num(match o["$n"].as_str().expect("a number's text") {
                "NaN" => f64::NAN,
                "Infinity" => f64::INFINITY,
                "-Infinity" => f64::NEG_INFINITY,
                n => n.parse().expect("a number"),
            }),
            Value::Object(o) => {
                let mut obj = Obj::default();
                for e in o["$o"].as_array().expect("entries") {
                    obj.set(e[0].as_str().expect("a key").to_string(), dec(&e[1]));
                }
                Js::Obj(obj)
            }
            Value::Number(_) => panic!("numbers are encoded as $n"),
        }
    }

    /// Each value of tests/parity/yaml-stringify.json, and each document bun
    /// parsed there written back out, as bun wrote it.
    #[test]
    fn writes_as_bun_writes() {
        let text = include_str!("../../tests/parity/yaml-stringify.json");
        let cases = serde_json::from_str::<Value>(text).expect("the corpus is JSON")["cases"].as_array().expect("cases").clone();
        let mut failures = Vec::new();
        let mut docs = 0;
        for c in &cases {
            let expected = c["yaml"].as_str().expect("yaml");
            let (what, got) = match c["doc"].as_str() {
                Some(doc) => match parse(doc) {
                    Ok(v) => {
                        docs += 1;
                        // What is written reads back as the same value.
                        if parse(&stringify(&v)).map(|back| enc(&back)) != Ok(enc(&v)) {
                            failures.push(format!("{doc:?}: does not read back"));
                        }
                        (format!("{doc:?}"), stringify(&v))
                    }
                    Err(Unproven) => continue,
                },
                None => (c["value"].to_string(), stringify(&dec(&c["value"]))),
            };
            if got != expected {
                failures.push(format!("{what}: {got:?} != bun's {expected:?}"));
            }
        }
        assert!(cases.len() > 5000 && docs > 200, "{} cases, {docs} documents", cases.len());
        assert!(failures.is_empty(), "{} disagreements:\n{}", failures.len(), failures.join("\n"));
    }

    #[test]
    fn json_and_string_of_values() {
        let mut o = Obj::default();
        o.set("b".into(), Js::Arr(vec![Js::Num(-0.0), Js::Num(f64::NAN), Js::Num(1e21), Js::Null]));
        o.set("1".into(), Js::Str("q\"\\\n\u{1}\u{7f}\u{2028}é".into()));
        let v = Js::Obj(o);
        assert_eq!(v.to_json(), "{\"1\":\"q\\\"\\\\\\n\\u0001\u{7f}\u{2028}é\",\"b\":[0,null,1e+21,null]}");
        assert_eq!(v.js_string(), "[object Object]");
        assert_eq!(Js::Arr(vec![Js::Num(1.5), Js::Null, Js::Arr(vec![Js::Bool(true), Js::Str("x".into())])]).js_string(), "1.5,,true,x");
    }
}
