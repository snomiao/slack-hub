//! settings.yml as `Bun.YAML.parse` reads it (ts/scope.ts, ts/identity.ts,
//! ts/inbox.ts), and every YAML file slack-hub writes as `Bun.YAML.stringify`
//! writes it (`stringify`, below `parse`).
//!
//! The reading is bun 1.4.0's own parser, ported (rs/src/yaml_parser.rs):
//! anchors, aliases and merge keys, tags, directives, several documents (an
//! array of them), every number form bun resolves, and the error bun throws
//! for a document it fails on, in its words. This module turns the parser's
//! graph into the value bun builds: objects with JavaScript's key order and
//! key strings. Two things a tree of `Js` values cannot hold are errors of
//! the binary's own: a cyclic alias (bun makes an object that contains
//! itself) and a document whose aliases expand past `MAX_VALUES`. A list or
//! mapping a document names twice becomes two equal values here, so a file
//! slack-hub rewrites (settings.local.yml, say) has it written out in full
//! at each place, where bun writes it once with an anchor and an alias.
//!
//! tests/parity/settings-yaml.json holds what bun makes of each document of a
//! corpus, and tests/parity/yaml-stringify.json what bun writes for each value
//! of another; the tests at the bottom check this module against both, and
//! tests/parity/global.test.ts and scope.test.ts check that bun still does.

use crate::js;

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

#[path = "yaml_parser.rs"]
mod parser;

use parser::{Expr, Node};

/// Why `Bun.YAML.parse` fails: the message of the error it throws (or, for a
/// document the binary cannot hold as a value, its own).
#[derive(Clone, Debug, PartialEq)]
pub struct YamlError(pub String);

/// More values than the binary makes of one document once its aliases are
/// expanded (bun shares them; a `Js` is a tree).
const MAX_VALUES: usize = 1 << 20;

/// `Bun.YAML.parse(text)`: bun's parser (rs/src/yaml_parser.rs), its graph
/// made into the values bun gives JavaScript. A stream of several documents
/// is an array of them.
pub fn parse(text: &str) -> Result<Js, YamlError> {
    // The parser recurses as bun's does, up to `MAX_DEPTH` nodes deep: on a
    // stack of its own, since a Windows main thread has 1 MB.
    std::thread::scope(|s| match std::thread::Builder::new().stack_size(64 << 20).spawn_scoped(s, || parse_here(text)) {
        Ok(h) => h.join().unwrap_or_else(|e| std::panic::resume_unwind(e)),
        Err(_) => parse_here(text),
    })
}

fn parse_here(text: &str) -> Result<Js, YamlError> {
    let stream = parser::parse(text.as_bytes()).map_err(|(e, at_eof)| match e {
        parser::ParseError::StackOverflow | parser::ParseError::OutOfMemory => YamlError(e.message(at_eof).into()),
        e => YamlError(format!("YAML Parse error: {}", e.message(at_eof))),
    })?;
    let mut made = Made { nodes: &stream.nodes, path: Vec::new(), count: 0 };
    match stream.docs.as_slice() {
        [] => Ok(Js::Null),
        [one] => made.value(*one),
        docs => Ok(Js::Arr(docs.iter().map(|d| made.value(*d)).collect::<Result<_, _>>()?)),
    }
}

/// bun's ParserCtx.toJS over the graph, as a tree.
struct Made<'a> {
    nodes: &'a [Node],
    /// The collections being made, outermost first.
    path: Vec<Expr>,
    count: usize,
}

impl Made<'_> {
    fn value(&mut self, e: Expr) -> Result<Js, YamlError> {
        self.count += 1;
        if self.count > MAX_VALUES {
            return Err(YamlError("the document holds too many values once its aliases are expanded".into()));
        }
        let node = &self.nodes[e.0];
        if matches!(node, Node::Arr(_) | Node::Obj(_)) {
            // A collection inside itself (a cyclic alias) is a JavaScript
            // object that holds itself, which a tree cannot.
            if self.path.contains(&e) {
                return Err(YamlError("a cyclic alias (an alias inside the node it names) is not supported".into()));
            }
            if self.path.len() >= parser::MAX_DEPTH * 4 {
                return Err(YamlError("Maximum call stack size exceeded.".into()));
            }
        }
        Ok(match node {
            Node::Null => Js::Null,
            Node::Bool(b) => Js::Bool(*b),
            Node::Num(n) => Js::Num(*n),
            Node::Str(s) => Js::Str(String::from_utf8_lossy(s).into_owned()),
            Node::Arr(items) => {
                self.path.push(e);
                let items = items.iter().map(|i| self.value(*i)).collect::<Result<Vec<_>, _>>();
                self.path.pop();
                Js::Arr(items?)
            }
            Node::Obj(props) => {
                self.path.push(e);
                let mut o = Obj::default();
                for p in props {
                    let key = match self.value(p.key) {
                        Ok(k) => k,
                        Err(err) => {
                            self.path.pop();
                            return Err(err);
                        }
                    };
                    let value = match self.value(p.value) {
                        Ok(v) => v,
                        Err(err) => {
                            self.path.pop();
                            return Err(err);
                        }
                    };
                    // `put_may_be_index` with the key's ToString: an own
                    // property even for `__proto__`.
                    o.set(key.js_string(), value);
                }
                self.path.pop();
                Js::Obj(o)
            }
        })
    }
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

    /// Each document of the corpus: what bun made of it, or the message it
    /// failed with; `rust` marks the documents the binary answers with an
    /// error of its own.
    #[test]
    fn agrees_with_bun() {
        let mut failures = Vec::new();
        for c in corpus() {
            let yaml = c["yaml"].as_str().unwrap();
            let got = parse(yaml);
            let expected = match c["rust"].as_str() {
                Some(own) => json!({ "$error": own }),
                None => c["parse"].clone(),
            };
            let got = match &got {
                Ok(v) => enc(v),
                Err(YamlError(m)) => json!({ "$error": m }),
            };
            if got != expected {
                failures.push(format!("{yaml:?}: {got} != {expected}"));
            }
        }
        assert!(failures.is_empty(), "{} disagreements:\n{}", failures.len(), failures.join("\n"));
    }

    #[test]
    fn numbers() {
        let n = |s: &str| parse(&format!("v: {s}\n")).map(|v| enc(v.get("v").unwrap()));
        assert_eq!(n("007"), Ok(json!({"$n": "7"})));
        assert_eq!(n("-0"), Ok(json!({"$n": "-0"})));
        assert_eq!(n("1.e3"), Ok(json!({"$n": "1000"})));
        assert_eq!(n(".5"), Ok(json!({"$n": "0.5"})));
        assert_eq!(n("+1E-5"), Ok(json!({"$n": "0.00001"})));
        assert_eq!(n("1_000"), Ok(json!("1_000")));
        assert_eq!(n(".e3"), Ok(json!(".e3")));
        assert_eq!(n("1234567890123456"), Ok(json!({"$n": "1234567890123456"})));
        assert_eq!(n("1e999"), Ok(json!({"$n": "Infinity"})));
        assert_eq!(n("0x10"), Ok(json!({"$n": "16"})));
        assert_eq!(n("-0o17"), Ok(json!({"$n": "-15"})));
        assert_eq!(n("0x10000000000000000"), Ok(json!("0x10000000000000000")));
        assert_eq!(n("-.inf"), Ok(json!({"$n": "-Infinity"})));
    }

    /// Nesting past the parser's depth is bun's stack overflow, in the
    /// binary's own measure; it must not overflow the binary's stack, which
    /// is 1 MB on a Windows main thread.
    #[test]
    fn deep_nesting_stops_before_the_stack_does() {
        let run = |doc: String| std::thread::Builder::new().stack_size(1 << 20).spawn(move || parse(&doc)).unwrap().join().unwrap();
        let deep = |n: usize| format!("{}{}", "[".repeat(n), "]".repeat(n));
        assert!(run(deep(100)).is_ok());
        assert_eq!(run(deep(5000)), Err(YamlError("Maximum call stack size exceeded.".into())));
        let block: String = (0..500).map(|i| format!("{}k{i}:\n", " ".repeat(i))).collect();
        assert_eq!(run(block), Err(YamlError("Maximum call stack size exceeded.".into())));
        let seq: String = (0..500).map(|i| format!("{}- \n", "  ".repeat(i))).collect();
        assert!(run(seq).is_err());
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
        let mut shared = 0;
        for c in &cases {
            let expected = c["yaml"].as_str().expect("yaml");
            // A collection the document names twice (an alias of it) bun
            // writes once, anchored, and aliased after: the binary's values
            // are a tree, which writes each place out in full (Rust-only).
            if c["doc"].is_string() && expected.lines().any(|l| l.trim_start().starts_with(['&', '*'])) {
                shared += 1;
                continue;
            }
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
                    Err(_) => continue,
                },
                None => (c["value"].to_string(), stringify(&dec(&c["value"]))),
            };
            if got != expected {
                failures.push(format!("{what}: {got:?} != bun's {expected:?}"));
            }
        }
        assert!(cases.len() > 5000 && docs > 200, "{} cases, {docs} documents", cases.len());
        // Two shared lists, three cyclic documents (which the binary does not read).
        assert_eq!(shared, 5, "documents bun writes with anchors");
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
