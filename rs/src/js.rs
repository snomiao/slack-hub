//! The JavaScript semantics the TypeScript CLI's output depends on.
//!
//! A ported command has to print what the TypeScript prints, byte for byte, so
//! wherever the TypeScript lets the language decide — how a number is written,
//! what `Number("…")` makes of a string, which characters `trim()` removes,
//! the key order `JSON.stringify` writes — this module does what the language
//! does. Each function names the JavaScript it stands for.

use crate::unicode;
use serde_json::{Map, Value};

/// `Number.prototype.toString()`: the shortest digits that read back as the
/// same double, written as ECMAScript's Number::toString lays them out.
pub fn num_to_string(x: f64) -> String {
    if x.is_nan() {
        return "NaN".into();
    }
    if x == 0.0 {
        return "0".into();
    }
    if x.is_infinite() {
        return if x > 0.0 { "Infinity" } else { "-Infinity" }.into();
    }
    // Rust's `{:e}` writes the shortest round-trip digits: "1.2345e3", "5e-324".
    let sci = format!("{:e}", x.abs());
    let (mantissa, exp) = sci.split_once('e').expect("LowerExp always has an exponent");
    let digits: String = mantissa.chars().filter(|c| *c != '.').collect();
    let k = digits.len() as i32;
    let n = exp.parse::<i32>().expect("LowerExp exponent is an integer") + 1;
    let mut out = String::new();
    if x < 0.0 {
        out.push('-');
    }
    if k <= n && n <= 21 {
        out.push_str(&digits);
        out.push_str(&"0".repeat((n - k) as usize));
    } else if 0 < n && n <= 21 {
        out.push_str(&digits[..n as usize]);
        out.push('.');
        out.push_str(&digits[n as usize..]);
    } else if -6 < n && n <= 0 {
        out.push_str("0.");
        out.push_str(&"0".repeat((-n) as usize));
        out.push_str(&digits);
    } else {
        out.push_str(&digits[..1]);
        if k > 1 {
            out.push('.');
            out.push_str(&digits[1..]);
        }
        let e = n - 1;
        out.push('e');
        out.push(if e >= 0 { '+' } else { '-' });
        out.push_str(&e.abs().to_string());
    }
    out
}

/// `Number.prototype.toFixed(digits)`: rounds the double's exact decimal
/// value half up (ECMAScript picks the larger n on a tie), unlike Rust's
/// `{:.N}`, which rounds half to even.
pub fn to_fixed(x: f64, digits: usize) -> String {
    if x.is_nan() {
        return "NaN".into();
    }
    if x.abs() >= 1e21 || x.is_infinite() {
        return num_to_string(x);
    }
    let neg = x < 0.0;
    // Exact: a double has at most 1074 binary fraction digits, so this many
    // decimal places hold its whole expansion and nothing gets rounded.
    let exact = format!("{:.1100}", x.abs());
    let (int_part, frac_part) = exact.split_once('.').expect("fixed precision has a point");
    let mut kept: Vec<u8> = int_part.bytes().chain(frac_part.bytes().take(digits)).collect();
    let next = frac_part.as_bytes().get(digits).copied().unwrap_or(b'0');
    if next >= b'5' {
        let mut i = kept.len();
        loop {
            if i == 0 {
                kept.insert(0, b'1');
                break;
            }
            i -= 1;
            if kept[i] == b'9' {
                kept[i] = b'0';
            } else {
                kept[i] += 1;
                break;
            }
        }
    }
    let s = String::from_utf8(kept).expect("ascii digits");
    let split = s.len() - digits;
    let mut out = String::new();
    if neg {
        out.push('-');
    }
    out.push_str(&s[..split]);
    if digits > 0 {
        out.push('.');
        out.push_str(&s[split..]);
    }
    out
}

/// The characters `String.prototype.trim()` removes, and `/\s/u` matches:
/// WhiteSpace and LineTerminator. Not Rust's `char::is_whitespace`, which
/// adds U+0085 and leaves out U+FEFF.
pub fn is_space(c: char) -> bool {
    matches!(
        c,
        '\u{9}' | '\u{A}' | '\u{B}' | '\u{C}' | '\u{D}' | ' ' | '\u{A0}' | '\u{1680}' | '\u{2000}'..='\u{200A}'
            | '\u{2028}' | '\u{2029}' | '\u{202F}' | '\u{205F}' | '\u{3000}' | '\u{FEFF}'
    )
}

/// `String.prototype.trim()`.
pub fn trim(s: &str) -> &str {
    s.trim_matches(is_space)
}

/// `Number(string)`: ECMAScript's StringToNumber.
pub fn string_to_number(s: &str) -> f64 {
    let t = trim(s);
    if t.is_empty() {
        return 0.0;
    }
    let radix = |prefix: &[&str], radix: u32| -> Option<f64> {
        let rest = prefix.iter().find_map(|p| t.strip_prefix(p))?;
        if rest.is_empty() || !rest.chars().all(|c| c.is_digit(radix)) {
            return Some(f64::NAN);
        }
        Some(rest.chars().fold(0.0, |acc, c| acc * radix as f64 + c.to_digit(radix).unwrap() as f64))
    };
    if let Some(v) = radix(&["0x", "0X"], 16).or_else(|| radix(&["0o", "0O"], 8)).or_else(|| radix(&["0b", "0B"], 2)) {
        return v;
    }
    let (sign, body) = match t.as_bytes()[0] {
        b'+' => (1.0, &t[1..]),
        b'-' => (-1.0, &t[1..]),
        _ => (1.0, t),
    };
    if body == "Infinity" {
        return sign * f64::INFINITY;
    }
    if !is_decimal_literal(body) {
        return f64::NAN;
    }
    sign * body.parse::<f64>().unwrap_or(f64::NAN)
}

/// StrUnsignedDecimalLiteral without Infinity: `1`, `1.`, `.5`, `1.5e-3`.
fn is_decimal_literal(s: &str) -> bool {
    let b = s.as_bytes();
    let mut i = 0;
    let int_start = i;
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
    }
    let mut digits = i - int_start;
    if i < b.len() && b[i] == b'.' {
        i += 1;
        let frac_start = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        digits += i - frac_start;
    }
    if digits == 0 {
        return false;
    }
    if i < b.len() && (b[i] == b'e' || b[i] == b'E') {
        i += 1;
        if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
            i += 1;
        }
        let exp_start = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        if i == exp_start {
            return false;
        }
    }
    i == b.len()
}

/// `parseInt(s, 10)`.
pub fn parse_int(s: &str) -> f64 {
    let t = s.trim_start_matches(is_space);
    let (sign, body) = match t.as_bytes().first() {
        Some(b'+') => (1.0, &t[1..]),
        Some(b'-') => (-1.0, &t[1..]),
        _ => (1.0, t),
    };
    let digits: String = body.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        return f64::NAN;
    }
    sign * digits.parse::<f64>().unwrap_or(f64::NAN)
}

/// `Number(value)` for a JSON value; `None` is `undefined`.
pub fn to_number(v: Option<&Value>) -> f64 {
    match v {
        None => f64::NAN,
        Some(Value::Null) => 0.0,
        Some(Value::Bool(b)) => f64::from(u8::from(*b)),
        Some(Value::Number(n)) => n.as_f64().unwrap_or(f64::NAN),
        Some(Value::String(s)) => string_to_number(s),
        Some(v @ Value::Array(_)) => string_to_number(&to_string(Some(v))),
        Some(Value::Object(_)) => f64::NAN,
    }
}

/// `String(value)`, as a template literal writes it; `None` is `undefined`.
pub fn to_string(v: Option<&Value>) -> String {
    match v {
        None => "undefined".into(),
        Some(Value::Null) => "null".into(),
        Some(Value::Bool(b)) => b.to_string(),
        Some(Value::Number(n)) => num_to_string(n.as_f64().unwrap_or(f64::NAN)),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(a)) => a
            .iter()
            .map(|e| if e.is_null() { String::new() } else { to_string(Some(e)) })
            .collect::<Vec<_>>()
            .join(","),
        Some(Value::Object(_)) => "[object Object]".into(),
    }
}

/// JavaScript truthiness; `None` is `undefined`.
pub fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|x| x != 0.0 && !x.is_nan()),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(_) | Value::Object(_)) => true,
    }
}

/// `a ?? b`.
pub fn coalesce<'a>(a: Option<&'a Value>, b: Option<&'a Value>) -> Option<&'a Value> {
    match a {
        None | Some(Value::Null) => b,
        some => some,
    }
}

/// `x[key]` where `x` went through the TypeScript's `asRecord`: anything but
/// a plain object reads as `{}`.
pub fn get<'a>(v: Option<&'a Value>, key: &str) -> Option<&'a Value> {
    match v {
        Some(Value::Object(m)) => m.get(key),
        _ => None,
    }
}

/// The TypeScript's `asArray`: anything but an array reads as `[]`.
pub fn array(v: Option<&Value>) -> &[Value] {
    match v {
        Some(Value::Array(a)) => a,
        _ => &[],
    }
}

/// `a === b` for two property reads; `None` is `undefined`. Objects and
/// arrays are distinct references, so never equal.
pub fn strict_eq(a: Option<&Value>, b: Option<&Value>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(Value::Null), Some(Value::Null)) => true,
        (Some(Value::Bool(x)), Some(Value::Bool(y))) => x == y,
        (Some(Value::Number(x)), Some(Value::Number(y))) => x.as_f64() == y.as_f64(),
        (Some(Value::String(x)), Some(Value::String(y))) => x == y,
        _ => false,
    }
}

/// An array index key, which JavaScript objects list first, in numeric order.
pub fn is_index_key(k: &str) -> bool {
    if k == "0" {
        return true;
    }
    !k.is_empty() && !k.starts_with('0') && k.len() <= 10 && k.bytes().all(|b| b.is_ascii_digit()) && k.parse::<u64>().is_ok_and(|n| n < 4_294_967_295)
}

/// An object's keys in the order JavaScript enumerates them
/// (`Object.keys`, `JSON.stringify`): array indices ascending, then the rest
/// in insertion order.
pub fn key_order(m: &Map<String, Value>) -> Vec<&String> {
    let mut idx: Vec<&String> = m.keys().filter(|k| is_index_key(k)).collect();
    idx.sort_by_key(|k| k.parse::<u64>().unwrap_or(0));
    idx.extend(m.keys().filter(|k| !is_index_key(k)));
    idx
}

/// `JSON.stringify(value, null, 2)`.
pub fn stringify_pretty(v: &Value) -> String {
    let mut out = String::new();
    write_json(&mut out, v, Some(0));
    out
}

/// `JSON.stringify(value)`: compact, keys in JavaScript's order, numbers as
/// JavaScript writes them (what a jsonl line and a POST body hold).
pub fn stringify(v: &Value) -> String {
    let mut out = String::new();
    write_json(&mut out, v, None);
    out
}

/// One value; `depth` is `None` for the compact form.
fn write_json(out: &mut String, v: &Value, depth: Option<usize>) {
    let inner = depth.map(|d| d + 1);
    match v {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => {
            let x = n.as_f64().unwrap_or(f64::NAN);
            out.push_str(&if x.is_finite() { num_to_string(x) } else { "null".into() });
        }
        Value::String(s) => quote(out, s),
        Value::Array(a) => {
            if a.is_empty() {
                out.push_str("[]");
                return;
            }
            out.push('[');
            for (i, e) in a.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                indent(out, inner);
                write_json(out, e, inner);
            }
            indent(out, depth);
            out.push(']');
        }
        Value::Object(m) => {
            if m.is_empty() {
                out.push_str("{}");
                return;
            }
            out.push('{');
            for (i, k) in key_order(m).into_iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                indent(out, inner);
                quote(out, k);
                out.push_str(if depth.is_some() { ": " } else { ":" });
                write_json(out, &m[k.as_str()], inner);
            }
            indent(out, depth);
            out.push('}');
        }
    }
}

/// A line break and the indent of `depth`; nothing in the compact form.
fn indent(out: &mut String, depth: Option<usize>) {
    let Some(depth) = depth else { return };
    out.push('\n');
    for _ in 0..depth {
        out.push_str("  ");
    }
}

/// JSON.stringify's QuoteJSONString.
fn quote(out: &mut String, s: &str) {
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

/// A string's length in UTF-16 code units, as `.length` counts it.
pub fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

/// `s.padEnd(n, fill).slice(0, n)` in UTF-16 code units. A surrogate pair cut
/// in half becomes U+FFFD, which is what writing the lone half as UTF-8 gives.
pub fn pad_end_slice(s: &str, n: usize, fill: char) -> String {
    let mut units: Vec<u16> = s.encode_utf16().collect();
    while units.len() < n {
        units.push(fill as u16);
    }
    units.truncate(n);
    String::from_utf16_lossy(&units)
}

/// `s.slice(0, n)` in UTF-16 code units, as UTF-8 writes the result: a
/// surrogate pair cut in half becomes U+FFFD (`Buffer.from(text, "utf8")`).
pub fn slice_utf16(s: &str, n: usize) -> String {
    let units: Vec<u16> = s.encode_utf16().take(n).collect();
    String::from_utf16_lossy(&units)
}

/// The table's lower case of `c`, `None` where that is `c` itself.
fn table_lower(c: char) -> Option<&'static str> {
    let at = unicode::LOWER.binary_search_by_key(&(c as u32), |&(code, _)| code).ok()?;
    Some(unicode::LOWER[at].1)
}

/// Whether the table's Unicode assigns `c`.
pub fn assigned(c: char) -> bool {
    let code = c as u32;
    let at = unicode::ASSIGNED.partition_point(|&(from, _)| from <= code);
    at > 0 && code <= unicode::ASSIGNED[at - 1].1
}

thread_local! {
    /// Unicode's Final_Sigma context (SpecialCasing.txt), which ICU applies
    /// to a capital sigma: after a cased letter (case-ignorable ones between)
    /// and not before one.
    static FINAL_SIGMA: crate::jsre::Re =
        crate::jsre::Re::new("(?<=\\p{Cased}\\p{Case_Ignorable}*)\\u03a3(?!\\p{Case_Ignorable}*\\p{Cased})", "gu").expect("a pattern of our own");
}

/// `text.toLowerCase()`: each character's lower case from the table recorded
/// under bun (rs/src/unicode.rs), whatever the toolchain's own tables say,
/// and a capital sigma σ, or ς where it ends a word (Final_Sigma), as ICU
/// lowers it. Always `Some`.
///
/// Where a runtime may differ: a bun whose ICU has another Unicode than the
/// table's (case pairs added since, code points the table leaves
/// unassigned), and the Final_Sigma context, read with regress's Cased and
/// Case_Ignorable, whose Unicode may lag the table's.
pub fn to_lower(text: &str) -> Option<String> {
    if text.is_ascii() {
        return Some(text.to_ascii_lowercase());
    }
    let finals: Vec<usize> = if text.contains('\u{3a3}') {
        let units = crate::jsre::utf16(text);
        FINAL_SIGMA.with(|re| re.all(&units).into_iter().map(|m| m.start).collect())
    } else {
        Vec::new()
    };
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for c in text.chars() {
        if c == '\u{3a3}' {
            out.push(if finals.contains(&at) { '\u{3c2}' } else { '\u{3c3}' });
        } else {
            match table_lower(c) {
                Some(lower) => out.push_str(lower),
                None => out.push(c),
            }
        }
        at += c.len_utf16();
    }
    Some(out)
}

/// `text.toLowerCase()` for comparing with another text: `text` the lower
/// case, `sigma` whether a capital sigma was in it.
pub struct Lower {
    pub text: String,
    pub sigma: bool,
}

impl Lower {
    /// `this === other`. Always `Some`.
    pub fn equals(&self, other: &str) -> Option<bool> {
        Some(self.text == other)
    }

    /// `this.includes(needle)`. Always `Some`.
    pub fn includes(&self, needle: &str) -> Option<bool> {
        Some(self.text.contains(needle))
    }
}

/// `text.toLowerCase()` as a `Lower`. Always `Some`.
pub fn to_lower_sigma(text: &str) -> Option<Lower> {
    Some(Lower { text: to_lower(text)?, sigma: text.contains('\u{3a3}') })
}

/// String.prototype.replace's GetSubstitution for a match without capture
/// groups: `$$`, `$&`, `` $` `` and `$'` are expanded, anything else is kept.
pub fn substitution(replacement: &str, haystack: &str, at: usize, matched: &str) -> String {
    if !replacement.contains('$') {
        return replacement.to_string();
    }
    let mut out = String::new();
    let mut chars = replacement.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '$' {
            out.push(c);
            continue;
        }
        match chars.peek() {
            Some('$') => {
                out.push('$');
                chars.next();
            }
            Some('&') => {
                out.push_str(matched);
                chars.next();
            }
            Some('`') => {
                out.push_str(&haystack[..at]);
                chars.next();
            }
            Some('\'') => {
                out.push_str(&haystack[at + matched.len()..]);
                chars.next();
            }
            _ => out.push('$'),
        }
    }
    out
}

/// `haystack.replaceAll(needle, replacement)` for a string needle.
pub fn replace_all(haystack: &str, needle: &str, replacement: &str) -> String {
    if needle.is_empty() {
        // Not reachable from the callers (their needles are never empty).
        return haystack.to_string();
    }
    let mut out = String::new();
    let mut last = 0;
    for (at, m) in haystack.match_indices(needle) {
        out.push_str(&haystack[last..at]);
        out.push_str(&substitution(replacement, haystack, at, m));
        last = at + m.len();
    }
    out.push_str(&haystack[last..]);
    out
}

/// `JSON.parse(text)` where a throw is caught: `Ok(None)` when it throws,
/// `Ok(Some(value))` when it reads (see `parse_json`). Never `Err`.
pub fn json_parse(text: &str) -> Result<Option<Value>, ()> {
    Ok(parse_json(text))
}

/// `JSON.parse(text)`, `None` where it throws (a SyntaxError).
///
/// serde_json reads what it can; JSON that JSON.parse takes and serde_json
/// does not is read here as JavaScript holds it, as close as a
/// `serde_json::Value` can carry it:
/// - a lone surrogate escape (`"\ud800"`) is U+FFFD, which is what printing
///   the JavaScript string as UTF-8 writes (`JSON.stringify` would write the
///   escape instead);
/// - a number past f64 (`1e400`), Infinity to JavaScript, is `null`, which is
///   what `JSON.stringify` writes for it (`String()` would write `Infinity`);
/// - nesting deeper than serde_json's limit is read whole.
pub fn parse_json(text: &str) -> Option<Value> {
    match serde_json::from_str::<Value>(text) {
        Ok(v) => Some(v),
        Err(_) if crate::api::js_json_parses(text) => Some(Lenient { b: text.as_bytes(), i: 0 }.document()),
        Err(_) => None,
    }
}

/// The reader behind `parse_json`, for text `js_json_parses` has accepted
/// (so it never meets a syntax error), without recursion.
struct Lenient<'a> {
    b: &'a [u8],
    i: usize,
}

/// An array or object being read.
enum Open {
    Array(Vec<Value>),
    Object(Map<String, Value>, String),
}

impl Lenient<'_> {
    fn ws(&mut self) {
        while self.i < self.b.len() && matches!(self.b[self.i], b' ' | b'\t' | b'\n' | b'\r') {
            self.i += 1;
        }
    }

    fn document(&mut self) -> Value {
        let mut stack: Vec<Open> = Vec::new();
        loop {
            self.ws();
            let mut value = match self.b[self.i] {
                b'{' | b'[' => {
                    let open = self.b[self.i];
                    self.i += 1;
                    self.ws();
                    if self.b[self.i] == if open == b'{' { b'}' } else { b']' } {
                        self.i += 1;
                        if open == b'{' { Value::Object(Map::new()) } else { Value::Array(Vec::new()) }
                    } else {
                        stack.push(if open == b'{' { Open::Object(Map::new(), self.key()) } else { Open::Array(Vec::new()) });
                        continue;
                    }
                }
                b'"' => Value::String(self.string()),
                b't' => {
                    self.i += 4;
                    Value::Bool(true)
                }
                b'f' => {
                    self.i += 5;
                    Value::Bool(false)
                }
                b'n' => {
                    self.i += 4;
                    Value::Null
                }
                _ => self.number(),
            };
            // The value ends what it is in, or that goes on.
            loop {
                let Some(top) = stack.last_mut() else { return value };
                match top {
                    Open::Array(a) => a.push(value),
                    Open::Object(m, k) => {
                        m.insert(std::mem::take(k), value);
                    }
                }
                self.ws();
                let c = self.b[self.i];
                self.i += 1;
                if c == b',' {
                    if let Some(Open::Object(_, k)) = stack.last_mut() {
                        *k = self.key();
                    }
                    break;
                }
                value = match stack.pop() {
                    Some(Open::Array(a)) => Value::Array(a),
                    Some(Open::Object(m, _)) => Value::Object(m),
                    None => unreachable!("a closing bracket has its opening one"),
                };
            }
        }
    }

    /// A key and its colon.
    fn key(&mut self) -> String {
        self.ws();
        let k = self.string();
        self.ws();
        self.i += 1;
        k
    }

    /// A string at its opening quote: its UTF-16 code units, a lone
    /// surrogate among them U+FFFD.
    fn string(&mut self) -> String {
        self.i += 1;
        let mut units: Vec<u16> = Vec::new();
        loop {
            let c = self.b[self.i];
            match c {
                b'"' => break,
                b'\\' => {
                    let e = self.b[self.i + 1];
                    self.i += 2;
                    let unit = match e {
                        b'b' => 8,
                        b'f' => 12,
                        b'n' => 10,
                        b'r' => 13,
                        b't' => 9,
                        b'u' => {
                            let hex = std::str::from_utf8(&self.b[self.i..self.i + 4]).expect("hex digits");
                            self.i += 4;
                            u16::from_str_radix(hex, 16).expect("hex digits")
                        }
                        other => u16::from(other),
                    };
                    units.push(unit);
                }
                _ => {
                    let len = match c {
                        0..=0x7f => 1,
                        0xc0..=0xdf => 2,
                        0xe0..=0xef => 3,
                        _ => 4,
                    };
                    let ch = std::str::from_utf8(&self.b[self.i..self.i + len]).expect("the text is UTF-8");
                    units.extend(ch.encode_utf16());
                    self.i += len;
                }
            }
        }
        self.i += 1;
        String::from_utf16_lossy(&units)
    }

    /// A number as serde_json reads it, or `null` past f64.
    fn number(&mut self) -> Value {
        let start = self.i;
        while self.i < self.b.len() && matches!(self.b[self.i], b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9') {
            self.i += 1;
        }
        let lexeme = std::str::from_utf8(&self.b[start..self.i]).expect("ASCII");
        serde_json::from_str::<Value>(lexeme).unwrap_or(Value::Null)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_parse_is_json_parse_in_a_try() {
        assert_eq!(json_parse(r#"{"a":[1]}"#), Ok(Some(serde_json::json!({ "a": [1] }))));
        assert_eq!(json_parse("{not json"), Ok(None));
        assert_eq!(json_parse("\u{feff}{}"), Ok(None));
        assert_eq!(json_parse(r#"{"x":1e400,"y":[1,-1e999,2.5]}"#), Ok(Some(serde_json::json!({ "x": null, "y": [1, null, 2.5] }))));
        assert_eq!(json_parse(r#"{"s":"a\ud800b\ud83d\ude00\n\u00e9é","t":[{},[]],"s":"\udc00"}"#), Ok(Some(serde_json::json!({ "s": "\u{fffd}", "t": [{}, []] }))));
        assert_eq!(json_parse(r#"["\ud800", {"k\ud800": true}, false, null, "😀\"\\\/"]"#), Ok(Some(serde_json::json!(["\u{fffd}", { "k\u{fffd}": true }, false, null, "😀\"\\/"]))));
        let deep = format!("{}1e400{}", "[".repeat(300), "]".repeat(300));
        let mut v = parse_json(&deep).unwrap();
        for _ in 0..300 {
            v = v.as_array().unwrap()[0].clone();
        }
        assert_eq!(v, Value::Null);
        assert_eq!(parse_json(r#"{"a":"\ud800""#), None);
    }

    #[test]
    fn numbers_print_as_javascript_does() {
        for (x, s) in [
            (1.0, "1"), (1.5, "1.5"), (-0.0, "0"), (1e21, "1e+21"), (1e-7, "1e-7"), (123e-20, "1.23e-18"),
            (12345678901234567890.0, "12345678901234567000"), (0.1, "0.1"), (100.0, "100"), (5e-324, "5e-324"),
            (1.7976931348623157e308, "1.7976931348623157e+308"), (-1.25e-5, "-0.0000125"), (0.000001, "0.000001"),
            (123456789012345680000.0, "123456789012345680000"), (1700000000.5, "1700000000.5"),
        ] {
            assert_eq!(num_to_string(x), s, "{x}");
        }
    }

    #[test]
    fn to_fixed_rounds_half_up_on_the_exact_value() {
        assert_eq!(to_fixed(1.25, 1), "1.3");
        assert_eq!(to_fixed(1.35, 1), "1.4");
        assert_eq!(to_fixed(1048575.0 / 1024.0, 1), "1024.0");
        assert_eq!(to_fixed(5.0, 1), "5.0");
        assert_eq!(to_fixed(9.96, 1), "10.0");
        assert_eq!(to_fixed(0.05, 1), "0.1");
    }

    #[test]
    fn number_conversion() {
        assert_eq!(string_to_number(""), 0.0);
        assert_eq!(string_to_number(" 5 "), 5.0);
        assert_eq!(string_to_number("0x10"), 16.0);
        assert_eq!(string_to_number("1e2"), 100.0);
        assert!(string_to_number("inf").is_nan());
        assert!(string_to_number("1_0").is_nan());
        assert_eq!(string_to_number("-Infinity"), f64::NEG_INFINITY);
        assert_eq!(string_to_number(".5"), 0.5);
        assert_eq!(string_to_number("5."), 5.0);
        assert!(string_to_number("-0x10").is_nan());
        assert_eq!(parse_int(" 1.9s"), 1.0);
        assert!(parse_int("soon").is_nan());
    }

    #[test]
    fn replacement_patterns() {
        assert_eq!(replace_all("a<x>b", "<x>", "$&-$$-$`-$'-$1"), "a<x>-$-a-b-$1b");
    }

    #[test]
    fn compact_json_is_json_stringify() {
        let v: Value = serde_json::from_str(r#"{"b":[1.0,-0.0,1e21,{"x":null}],"2":"two","a":{},"e":[],"s":"q\"\\\u0001\u2028"}"#).unwrap();
        assert_eq!(stringify(&v), "{\"2\":\"two\",\"b\":[1,0,1e+21,{\"x\":null}],\"a\":{},\"e\":[],\"s\":\"q\\\"\\\\\\u0001\u{2028}\"}");
        assert_eq!(stringify_pretty(&serde_json::json!({"a": [1, {}], "b": []})), "{\n  \"a\": [\n    1,\n    {}\n  ],\n  \"b\": []\n}");
    }

    #[test]
    fn slices_and_lower_case() {
        assert_eq!(slice_utf16("ab😀c", 3), "ab\u{FFFD}");
        assert_eq!(slice_utf16("ab😀c", 4), "ab😀");
        assert_eq!(slice_utf16("ab", 60), "ab");
        assert_eq!(to_lower("GENERAL-Ünï"), Some("general-ünï".into()));
        assert_eq!(to_lower("İD Kelvin \u{212a}"), Some("i\u{307}d kelvin k".into()));
        assert_eq!(to_lower("ΣΑ ΟΔΟΣ ΣΣ Σ. ΑΣ'Σ"), Some("σα οδος σς σ. ασ'ς".into()));
        assert_eq!(to_lower("\u{ab6c}\u{1c89}\u{10ffff}\u{1e900}"), Some("\u{ab6c}\u{1c8a}\u{10ffff}\u{1e922}".into()));
        let l = to_lower_sigma("ΣΤΑΘΗΣ").unwrap();
        assert_eq!((l.text.as_str(), l.sigma, l.equals("σταθης"), l.includes("θης")), ("σταθης", true, Some(true), Some(true)));
    }

    #[test]
    fn lower_case_answers_from_the_table_alone() {
        assert!(unicode::LOWER.windows(2).all(|w| w[0].0 < w[1].0));
        assert!(unicode::ASSIGNED.windows(2).all(|w| w[0].1 + 1 < w[1].0));
        let mut disagree = 0;
        for c in (0..=0x10ffffu32).filter_map(char::from_u32).filter(|&c| c != '\u{3a3}') {
            let table: String = table_lower(c).map_or_else(|| c.to_string(), String::from);
            assert_eq!(to_lower(&c.to_string()).as_deref(), Some(table.as_str()), "U+{:04X}", c as u32);
            if c.to_lowercase().collect::<String>() != table {
                disagree += 1;
            }
        }
        eprintln!("this toolchain and bun's Unicode {} disagree on {disagree} code point(s)", unicode::VERSION);
    }

    #[test]
    fn key_order_puts_indices_first() {
        let v: Value = serde_json::from_str(r#"{"b":1,"2":2,"a":3,"1":4,"01":5,"4294967295":6,"4294967294":7}"#).unwrap();
        let keys: Vec<&str> = key_order(v.as_object().unwrap()).into_iter().map(String::as_str).collect();
        assert_eq!(keys, ["1", "2", "4294967294", "b", "a", "01", "4294967295"]);
    }
}
