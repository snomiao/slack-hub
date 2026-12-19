//! yargs, as ts/cli.ts uses it: the command line read exactly as the
//! TypeScript reads it, and everything yargs answers before a command
//! handler runs.
//!
//! The command table (every command and subcommand, their positionals,
//! options, aliases, defaults, choices, `.demandCommand()`, `.conflicts()`,
//! `.strict()`) and the `--help` text of every command path are generated from
//! ts/cli.ts into `cli_table.rs` by scripts/cli-table.ts; this module is the
//! machinery that reads it, a port of yargs 18 and yargs-parser 22 limited to
//! the features the table uses (the generator refuses a table that needs more).
//!
//! # How a command line is read
//!
//! [`parse`] follows yargs' own order, and its [`Outcome`] says where it stopped:
//!
//! 1. Every command level parses the whole command line again with its own
//!    options; the first positional that names a subcommand enters it, else a
//!    `$0` default subcommand runs, if the level has one.
//! 2. `--help`/`-h`, or `help` as the last positional, prints the help of the
//!    level reached ([`Outcome::Help`]); else `--version` prints the version
//!    ([`Outcome::Version`]).
//! 3. A command with fewer positionals than its `<required>` ones fails with
//!    "Not enough non-option arguments" ([`Outcome::Fail`]).
//! 4. Otherwise the global middleware runs: [`Outcome::Pending`]. Its
//!    [`Pending::argv`] is the argv the middleware receives.
//! 5. [`Pending::validate`] then runs yargs' validation (demandCommand,
//!    required options, unknown arguments under `.strict()`, choices,
//!    conflicts) and gives the argv the command handler receives.
//!
//! The global middleware (ts/cli.ts main(), `.middleware(async (argv) => …,
//! true)`: identities, token resolution, refusals) is not part of this
//! module; main.rs runs it between steps 4 and 5 (see middleware.rs).
//!
//! # The argv
//!
//! [`Argv`] is yargs' argv as a JSON object, keys in the order JavaScript
//! enumerates them: `_` (the commands as typed, then any other positionals),
//! every option given with all its aliases and its camelCase/kebab-case
//! twins, every default, `$0` (`"slack"`), and the named positionals. JSON has
//! no `undefined`: a key yargs set to `undefined` (a number option given
//! without a value and without a default) holds `null`; yargs never sets
//! `null` itself here. JSON has no NaN or ±Infinity either: a number option
//! `Number()` makes one of them (`--count abc`) holds the string `"NaN"`,
//! `"Infinity"` or `"-Infinity"` (only a number option can, and its other
//! values are numbers). A lone surrogate (from `-😀`, split by UTF-16 units
//! as yargs-parser splits it) is U+FFFD, as bun writes it out.
//!
//! # What yargs does here that is easy to get wrong
//!
//! - Untyped values become numbers when they look like one (`5`, `-1.5`,
//!   `0x10`, `1e3`; not `010` or `1E3`) and their integer part is a safe
//!   integer; `number` options go through `Number()` (`010` is 10, `abc` NaN,
//!   `""` 0). Positionals stay strings while commands are matched, and `_`
//!   gets the same number treatment just before the handler.
//! - A repeated option becomes an array (`-w a -w b`), except booleans (the
//!   last wins), and except yargs-parser's increment quirk: a value equal to
//!   the number 1 adds one to what is there (`--x 1 --x 1` is 2, `--x a --x 1`
//!   is "a1").
//! - `--x` with no value is the option's default if it has one, else `""` for
//!   a string, `undefined` for a number, `true` for anything else.
//! - `-n10` and `-n=10` are `-n 10`; a short option takes the next argument as
//!   its value even when that is `--` or `-`.
//! - `--` ends the options, but its arguments do not count as positionals
//!   while positionals are filled: `slack search -- q` fails with "Not enough
//!   non-option arguments". They join `_` (as numbers where they look like
//!   one) before the handler, and `.strict()` does not complain about them.
//! - bun itself drops a `--` that comes first (`bun cli.ts -- x` gives the
//!   script `x`); main.rs does the same before calling [`parse`].
//! - "Not enough non-option arguments" comes before the global middleware;
//!   every other usage error after it. So without a token, `slack search q
//!   --bogus` says "No Slack token found", not "Unknown argument".
//! - `.demandCommand(1, "")` fails with the message `null`: console.error
//!   prints "null" (yellow on a terminal).
//! - A `$0` default subcommand runs when no subcommand is named; for it, the
//!   global middleware runs a second time, after the handler (yargs applies it
//!   again on the parent level).
//! - yargs crashes with a TypeError while printing help when an unknown
//!   option camel-cases to an Object.prototype member (`--to-string`):
//!   [`Help::Crash`], and main() prints JavaScriptCore's message, as
//!   ts/cli.ts's `main().catch` does.
//! - Hidden options (only `todo ls` has one) show in a command's help when
//!   `--undefined` is given (yargs loses `--show-hidden`'s name below the top
//!   level): a page of its own (`cli_table::HELP_HIDDEN`).
//! - Objects nested in argv by dotted options (`--a.b 1`) inherit
//!   Object.prototype: `--a.toString x` makes `a.toString` an array of the
//!   native function and `"x"`.
//!
//! # Language and width
//!
//! Help and messages are printed through [`Text`] (yargs/text.rs): in the
//! language yargs picks from the locale (y18n's strings for every locale
//! yargs ships) and wrapped at the terminal's width, as yargs and cliui do.

use crate::cli_table::{HELP, HELP_HIDDEN, LEVELS};
use crate::js;
use serde_json::{Map, Value};

mod text;
pub use text::{Arg, Col, Locale, Msg, Piece, Row, Text, Tr, HELP_CRASH};

// ─────────────────────────────── the table ───────────────────────────────

/// A default value, as `.option(…, { default })` gives it.
#[derive(Clone, Copy, Debug)]
pub enum Lit {
    Bool(bool),
    Num(f64),
    Str(&'static str),
    /// `[]`, the default yargs gives a variadic positional.
    EmptyArray,
}

/// A positional of a command string: `<a>` / `[a]`, `<a..>` variadic, `<a|b>` aliased.
#[derive(Debug)]
pub struct Positional {
    pub names: &'static [&'static str],
    pub variadic: bool,
}

/// A subcommand of a level.
#[derive(Debug)]
pub struct Command {
    /// The key yargs files the handler under; for a `$0` default command
    /// with aliases, its first alias (`todos ls`), else `$0`.
    pub key: &'static str,
    /// The other names it answers to.
    pub aliases: &'static [&'static str],
    /// Its own level in [`LEVELS`].
    pub level: usize,
    pub demanded: &'static [Positional],
    pub optional: &'static [Positional],
}

/// `.demandCommand(min, minMsg)`. A message of `Some("")` fails with `null`;
/// `None` is yargs' own "Not enough non-option arguments" message.
#[derive(Debug)]
pub struct DemandCommand {
    pub min: f64,
    pub max: f64,
    pub min_msg: Option<&'static str>,
    pub max_msg: Option<&'static str>,
}

/// One command level: what yargs holds once the command's builder has run.
/// The option lists are yargs' own (`yargs.getOptions()`), in its order.
#[derive(Debug)]
pub struct Level {
    /// Handler keys from the top, space-separated: `""`, `"channel ls"`.
    pub key: &'static str,
    pub keys: &'static [&'static str],
    pub alias: &'static [(&'static str, &'static [&'static str])],
    pub array: &'static [&'static str],
    pub boolean: &'static [&'static str],
    pub string: &'static [&'static str],
    pub number: &'static [&'static str],
    pub defaults: &'static [(&'static str, Lit)],
    pub choices: &'static [(&'static str, &'static [&'static str])],
    /// `demandOption`: the key, and its message if it has one.
    pub demanded: &'static [(&'static str, Option<&'static str>)],
    pub hidden: &'static [&'static str],
    pub commands: &'static [Command],
    /// Index into `commands` of the `$0` default command.
    pub default_command: Option<usize>,
    pub demand_command: Option<DemandCommand>,
    pub conflicts: &'static [(&'static str, &'static [&'static str])],
    /// `.parserConfiguration({ "populate--": true })`.
    pub populate_double_dash: bool,
}

// ─────────────────────────────── JavaScript values ───────────────────────────────

/// A JavaScript value as yargs-parser builds them.
#[derive(Clone, Debug)]
enum V {
    Undef,
    Bool(bool),
    Num(f64),
    Str(String),
    Arr(Vec<V>),
    Obj(Obj),
    /// An Object.prototype member (`toString`, `constructor`, …) a nested
    /// plain object inherits, where yargs-parser looks it up.
    Fn(&'static str),
}

/// `String(Object.prototype[key])` as JavaScriptCore writes a native function.
fn native_source(key: &str) -> String {
    let name = if key == "constructor" { "Object" } else { key };
    format!("function {name}() {{\n    [native code]\n}}")
}

/// The Object.prototype member `key` names, if any (`__proto__` is
/// sanitized before any lookup).
fn proto_member(key: &str) -> Option<&'static str> {
    PROTO_KEYS.iter().copied().find(|k| *k == key && *k != "__proto__")
}

/// A plain object: keys in insertion order; [`Obj::keys`] lists them as
/// JavaScript enumerates them (array indices first, ascending).
#[derive(Clone, Debug, Default)]
struct Obj(Vec<(String, V)>);

/// `"5"` is an array index: JavaScript lists such keys first, in numeric order.
fn index_key(k: &str) -> Option<u64> {
    if k == "0" {
        return Some(0);
    }
    if k.is_empty() || k.starts_with('0') || k.len() > 10 || !k.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    k.parse::<u64>().ok().filter(|n| *n < 4_294_967_295)
}

impl Obj {
    fn get(&self, k: &str) -> Option<&V> {
        self.0.iter().find(|(x, _)| x == k).map(|(_, v)| v)
    }
    fn get_mut(&mut self, k: &str) -> Option<&mut V> {
        self.0.iter_mut().find(|(x, _)| x == k).map(|(_, v)| v)
    }
    fn has(&self, k: &str) -> bool {
        self.0.iter().any(|(x, _)| x == k)
    }
    fn set(&mut self, k: &str, v: V) {
        match self.get_mut(k) {
            Some(slot) => *slot = v,
            None => self.0.push((k.to_string(), v)),
        }
    }
    fn remove(&mut self, k: &str) {
        self.0.retain(|(x, _)| x != k);
    }
    /// `Object.keys`.
    fn keys(&self) -> Vec<String> {
        let mut idx: Vec<(u64, &String)> = self.0.iter().filter_map(|(k, _)| index_key(k).map(|n| (n, k))).collect();
        idx.sort_by_key(|(n, _)| *n);
        let mut out: Vec<String> = idx.into_iter().map(|(_, k)| k.clone()).collect();
        out.extend(self.0.iter().filter(|(k, _)| index_key(k).is_none()).map(|(k, _)| k.clone()));
        out
    }
    /// `o[k] === undefined`.
    fn undefined(&self, k: &str) -> bool {
        matches!(self.get(k), None | Some(V::Undef))
    }
}

impl V {
    fn s(x: &str) -> V {
        V::Str(x.to_string())
    }
    /// JavaScript truthiness.
    fn truthy(&self) -> bool {
        match self {
            V::Undef => false,
            V::Bool(b) => *b,
            V::Num(n) => *n != 0.0 && !n.is_nan(),
            V::Str(s) => !s.is_empty(),
            V::Arr(_) | V::Obj(_) | V::Fn(_) => true,
        }
    }
    /// `String(v)` (and `'' + v`).
    fn to_js_string(&self) -> String {
        match self {
            V::Undef => "undefined".into(),
            V::Bool(b) => b.to_string(),
            V::Num(n) => js::num_to_string(*n),
            V::Str(s) => s.clone(),
            V::Arr(a) => a.iter().map(|e| match e {
                V::Undef => String::new(),
                e => e.to_js_string(),
            }).collect::<Vec<_>>().join(","),
            V::Obj(_) => "[object Object]".into(),
            V::Fn(k) => native_source(k),
        }
    }
    /// `Number(v)`.
    fn to_js_number(&self) -> f64 {
        match self {
            V::Undef | V::Obj(_) | V::Fn(_) => f64::NAN,
            V::Bool(b) => f64::from(u8::from(*b)),
            V::Num(n) => *n,
            V::Str(s) => js::string_to_number(s),
            V::Arr(_) => js::string_to_number(&self.to_js_string()),
        }
    }
    /// The value as [`Argv`] holds it: `undefined` is `null`; integral
    /// numbers are JSON integers; what JSON has no number for (NaN,
    /// ±Infinity) and an inherited function are their `String()`; a lone
    /// surrogate is U+FFFD.
    fn to_json(&self) -> Value {
        match self {
            V::Undef => Value::Null,
            V::Bool(b) => Value::Bool(*b),
            V::Num(n) if !n.is_finite() => Value::String(js::num_to_string(*n)),
            V::Num(n) => num_json(*n),
            V::Str(s) => Value::String(lossy(s)),
            V::Arr(a) => Value::Array(a.iter().map(V::to_json).collect()),
            V::Obj(o) => Value::Object(obj_json(o)),
            V::Fn(k) => Value::String(native_source(k)),
        }
    }
}

fn num_json(n: f64) -> Value {
    if n.fract() == 0.0 && n.abs() <= 9_007_199_254_740_991.0 && !(n == 0.0 && n.is_sign_negative()) {
        Value::from(n as i64)
    } else {
        serde_json::Number::from_f64(n).map_or(Value::Null, Value::Number)
    }
}

fn obj_json(o: &Obj) -> Map<String, Value> {
    let mut m = Map::new();
    for k in o.keys() {
        m.insert(lossy(&k), o.get(&k).map_or(Value::Null, V::to_json));
    }
    m
}

/// `JSON.stringify(v)`.
fn stringify(v: &V) -> String {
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
                c => match lone_surrogate(c) {
                    Some(u) => out.push_str(&format!("\\u{u:04x}")),
                    None => out.push(c),
                },
            }
        }
        out.push('"');
    }
    fn write(out: &mut String, v: &V, in_array: bool) {
        match v {
            V::Undef | V::Fn(_) => out.push_str(if in_array { "null" } else { "undefined" }),
            V::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            V::Num(n) => out.push_str(&if n.is_finite() { js::num_to_string(*n) } else { "null".into() }),
            V::Str(s) => quote(out, s),
            V::Arr(a) => {
                out.push('[');
                for (i, e) in a.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    write(out, e, true);
                }
                out.push(']');
            }
            V::Obj(o) => {
                out.push('{');
                let mut first = true;
                for k in o.keys() {
                    let e = o.get(&k).expect("listed key");
                    if matches!(e, V::Undef | V::Fn(_)) {
                        continue;
                    }
                    if !first {
                        out.push(',');
                    }
                    first = false;
                    quote(out, &k);
                    out.push(':');
                    write(out, e, false);
                }
                out.push('}');
            }
        }
    }
    let mut out = String::new();
    write(&mut out, v, false);
    out
}

/// An insertion-ordered map with string keys, standing for the
/// `Object.create(null)` maps yargs-parser keeps.
#[derive(Clone, Debug)]
struct OMap<T>(Vec<(String, T)>);

impl<T> Default for OMap<T> {
    fn default() -> Self {
        OMap(Vec::new())
    }
}

impl<T: Clone> OMap<T> {
    fn get(&self, k: &str) -> Option<&T> {
        self.0.iter().find(|(x, _)| x == k).map(|(_, v)| v)
    }
    fn has(&self, k: &str) -> bool {
        self.0.iter().any(|(x, _)| x == k)
    }
    fn set(&mut self, k: &str, v: T) {
        match self.0.iter_mut().find(|(x, _)| x == k) {
            Some(slot) => slot.1 = v,
            None => self.0.push((k.to_string(), v)),
        }
    }
    /// `Object.keys` (none of these maps holds an array index for long:
    /// their keys are option names).
    fn keys(&self) -> Vec<String> {
        let mut idx: Vec<(u64, &String)> = self.0.iter().filter_map(|(k, _)| index_key(k).map(|n| (n, k))).collect();
        idx.sort_by_key(|(n, _)| *n);
        let mut out: Vec<String> = idx.into_iter().map(|(_, k)| k.clone()).collect();
        out.extend(self.0.iter().filter(|(k, _)| index_key(k).is_none()).map(|(k, _)| k.clone()));
        out
    }
}

// ─────────────────────────────── string helpers ───────────────────────────────

/// What `.` does not match in a JavaScript RegExp.
fn line_terminator(c: u16) -> bool {
    matches!(c, 0x0A | 0x0D | 0x2028 | 0x2029)
}

/// Where a lone surrogate (a JavaScript string's code unit that Rust's
/// strings cannot hold: yargs-parser splits `-😀` into its two halves) is
/// kept: the last 2048 code points of plane 16, U+10F800 for 0xD800 on.
const LONE_BASE: u32 = 0x10_F800;

fn lone_surrogate(c: char) -> Option<u32> {
    (c as u32 >= LONE_BASE).then(|| c as u32 - LONE_BASE + 0xD800)
}

/// A JavaScript string (UTF-16 code units) as a Rust one: lone surrogates
/// kept as [`lone_surrogate`]s.
fn js_string(units: &[u16]) -> String {
    char::decode_utf16(units.iter().copied())
        .map(|r| r.unwrap_or_else(|e| char::from_u32(LONE_BASE + u32::from(e.unpaired_surrogate()) - 0xD800).expect("in range")))
        .collect()
}

/// The string as it is written out (bun writes a lone surrogate as U+FFFD).
fn lossy(s: &str) -> String {
    s.chars().map(|c| if lone_surrogate(c).is_some() { '\u{FFFD}' } else { c }).collect()
}

/// Object.prototype members: a key that names one finds it where yargs looks
/// a key up in a plain object.
const PROTO_KEYS: &[&str] = &[
    "__proto__", "constructor", "hasOwnProperty", "isPrototypeOf", "propertyIsEnumerable", "toLocaleString",
    "toString", "valueOf", "__defineGetter__", "__defineSetter__", "__lookupGetter__", "__lookupSetter__",
];

/// yargs-parser's camelCase.
fn camel_case(s: &str) -> String {
    let lower = s.to_lowercase();
    let is_camel = s != lower && s != s.to_uppercase();
    let s: String = if is_camel { s.to_string() } else { lower };
    if !s.contains('-') && !s.contains('_') {
        return s;
    }
    let chars: Vec<char> = s.chars().collect();
    let lead = chars.iter().take_while(|c| **c == '-').count();
    let mut out = String::new();
    let mut upper_next = false;
    for (i, &c) in chars.iter().enumerate().skip(lead) {
        let mut piece: String = c.to_string();
        if upper_next {
            upper_next = false;
            piece = c.to_uppercase().collect();
        }
        if i != 0 && (c == '-' || c == '_') {
            upper_next = true;
        } else if c != '-' && c != '_' {
            out.push_str(&piece);
        }
    }
    out
}

/// yargs-parser's decamelize (its keys are option names: ASCII).
fn decamelize(s: &str) -> String {
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        let lower: String = c.to_lowercase().collect();
        if lower != c.to_string() && i > 0 {
            out.push('-');
            out.push_str(&lower);
        } else {
            out.push(c);
        }
    }
    out
}

/// `^-([0-9]+(\.[0-9]+)?|\.[0-9]+)$`
fn negative(s: &str) -> bool {
    let Some(rest) = s.strip_prefix('-') else { return false };
    let digits = |t: &str| !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit());
    if let Some(frac) = rest.strip_prefix('.') {
        return digits(frac);
    }
    match rest.split_once('.') {
        Some((int, frac)) => digits(int) && digits(frac),
        None => digits(rest),
    }
}

/// `^-?\d+(\.\d*)?(e-?\d+)?$`
fn short_number(s: &str) -> bool {
    let b = s.as_bytes();
    let mut i = usize::from(b.first() == Some(&b'-'));
    let start = i;
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
    }
    if i == start {
        return false;
    }
    if i < b.len() && b[i] == b'.' {
        i += 1;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
    }
    if i < b.len() && b[i] == b'e' {
        i += 1;
        if i < b.len() && b[i] == b'-' {
            i += 1;
        }
        let es = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        if i == es {
            return false;
        }
    }
    i == b.len()
}

/// yargs-parser's looksLikeNumber.
fn looks_like_number(v: &V) -> bool {
    let s = match v {
        V::Num(_) => return true,
        V::Str(s) => s.as_str(),
        _ => return false,
    };
    if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        if !hex.is_empty() && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return true;
        }
    }
    let b = s.as_bytes();
    if b.len() >= 2 && b[0] == b'0' && b[1] != b'.' {
        return false;
    }
    // ^[-]?(?:\d+(?:\.\d*)?|\.\d+)(e[-+]?\d+)?$
    let mut i = usize::from(b.first() == Some(&b'-'));
    let int_start = i;
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
    }
    if i > int_start {
        if i < b.len() && b[i] == b'.' {
            i += 1;
            while i < b.len() && b[i].is_ascii_digit() {
                i += 1;
            }
        }
    } else {
        if i >= b.len() || b[i] != b'.' {
            return false;
        }
        i += 1;
        let fs = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        if i == fs {
            return false;
        }
    }
    if i < b.len() && b[i] == b'e' {
        i += 1;
        if i < b.len() && (b[i] == b'-' || b[i] == b'+') {
            i += 1;
        }
        let es = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        if i == es {
            return false;
        }
    }
    i == b.len()
}

/// `parseFloat(s)`.
fn parse_float(s: &str) -> f64 {
    let t = s.trim_start_matches(js::is_space);
    let (sign, body) = match t.as_bytes().first() {
        Some(b'-') => (-1.0, &t[1..]),
        Some(b'+') => (1.0, &t[1..]),
        _ => (1.0, t),
    };
    if body.starts_with("Infinity") {
        return sign * f64::INFINITY;
    }
    let b = body.as_bytes();
    let mut i = 0;
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
    }
    let mut digits = i;
    let mut end = i;
    if i < b.len() && b[i] == b'.' {
        let mut j = i + 1;
        while j < b.len() && b[j].is_ascii_digit() {
            j += 1;
        }
        digits += j - i - 1;
        if digits > 0 {
            end = j;
        }
    }
    if digits == 0 {
        return f64::NAN;
    }
    if end < b.len() && (b[end] == b'e' || b[end] == b'E') {
        let mut j = end + 1;
        if j < b.len() && (b[j] == b'+' || b[j] == b'-') {
            j += 1;
        }
        let es = j;
        while j < b.len() && b[j].is_ascii_digit() {
            j += 1;
        }
        if j > es {
            end = j;
        }
    }
    sign * body[..end].parse::<f64>().unwrap_or(f64::NAN)
}

fn safe_integer(x: f64) -> bool {
    x.is_finite() && x.fract() == 0.0 && x.abs() <= 9_007_199_254_740_991.0
}

/// `orig + 1`, for yargs-parser's increment.
fn plus_one(orig: &V) -> V {
    match orig {
        V::Undef => V::Num(1.0),
        V::Num(n) => V::Num(n + 1.0),
        V::Bool(b) => V::Num(f64::from(u8::from(*b)) + 1.0),
        other => V::Str(format!("{}1", other.to_js_string())),
    }
}

// ─────────────────────────────── yargs-parser ───────────────────────────────

/// What yargs gives yargs-parser for one parse.
struct ParserOpts {
    keys: Vec<String>,
    alias: OMap<Vec<String>>,
    array: Vec<String>,
    boolean: Vec<String>,
    string: Vec<String>,
    number: Vec<String>,
    defaults: OMap<V>,
    populate_double_dash: bool,
    parse_positional_numbers: bool,
}

impl ParserOpts {
    fn of(level: &Level, populate_double_dash: bool, parse_positional_numbers: bool) -> ParserOpts {
        let own = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let mut defaults = OMap::default();
        for (k, lit) in level.defaults {
            defaults.set(k, lit_value(*lit));
        }
        let mut alias = OMap::default();
        for (k, a) in level.alias {
            alias.set(k, own(a));
        }
        ParserOpts {
            keys: own(level.keys),
            alias,
            array: own(level.array),
            boolean: own(level.boolean),
            string: own(level.string),
            number: own(level.number),
            defaults,
            populate_double_dash,
            parse_positional_numbers,
        }
    }
}

fn lit_value(l: Lit) -> V {
    match l {
        Lit::Bool(b) => V::Bool(b),
        Lit::Num(n) => V::Num(n),
        Lit::Str(s) => V::s(s),
        Lit::EmptyArray => V::Arr(Vec::new()),
    }
}

/// yargs-parser's `detailed()` result.
struct Detailed {
    argv: Obj,
    aliases: OMap<Vec<String>>,
    new_aliases: OMap<bool>,
}

struct Parser {
    aliases: OMap<Vec<String>>,
    arrays: Vec<String>,
    bools: Vec<String>,
    strings: Vec<String>,
    numbers: Vec<String>,
    defaults: OMap<V>,
    new_aliases: OMap<bool>,
    argv: Obj,
    parse_positional_numbers: bool,
}

/// combineAliases: aliases that reference each other, merged.
fn combine_aliases(aliases: &OMap<Vec<String>>) -> OMap<Vec<String>> {
    let mut arrays: Vec<Vec<String>> = aliases.keys().into_iter().map(|k| {
        let mut a = aliases.get(&k).cloned().unwrap_or_default();
        a.push(k);
        a
    }).collect();
    let mut change = true;
    while change {
        change = false;
        let mut i = 0;
        while i < arrays.len() {
            let mut ii = i + 1;
            while ii < arrays.len() {
                if arrays[i].iter().any(|v| arrays[ii].contains(v)) {
                    let other = arrays.remove(ii);
                    arrays[i].extend(other);
                    change = true;
                    break;
                }
                ii += 1;
            }
            i += 1;
        }
    }
    let mut out = OMap::default();
    for a in arrays {
        let mut seen: Vec<String> = Vec::new();
        for v in a {
            if !seen.contains(&v) {
                seen.push(v);
            }
        }
        if let Some(last) = seen.pop() {
            out.set(&last, seen);
        }
    }
    out
}

/// yargs-parser's parse, for the configuration yargs runs it with here.
///
/// The words are read as JavaScript reads them, by UTF-16 code units.
fn parse_args(args: &[String], o: &ParserOpts) -> Detailed {
    let combined = combine_aliases(&o.alias);
    let mut p = Parser {
        aliases: OMap::default(),
        arrays: o.array.clone(),
        bools: o.boolean.clone(),
        strings: o.string.clone(),
        numbers: o.number.clone(),
        defaults: o.defaults.clone(),
        new_aliases: OMap::default(),
        argv: Obj::default(),
        parse_positional_numbers: o.parse_positional_numbers,
    };
    p.argv.set("_", V::Arr(Vec::new()));
    // extendAliases(opts.key, aliases, opts.default, flags.arrays)
    let mut sources: Vec<Vec<String>> = vec![o.keys.clone(), combined.keys(), o.defaults.keys()];
    let mut arrays_keys: Vec<String> = Vec::new();
    for a in &o.array {
        if !arrays_keys.contains(a) {
            arrays_keys.push(a.clone());
        }
    }
    sources.push(arrays_keys);
    for keys in sources {
        for key in keys {
            if p.aliases.has(&key) {
                continue;
            }
            let mut list: Vec<String> = combined.get(&key).cloned().unwrap_or_default();
            let mut all: Vec<String> = list.clone();
            all.push(key.clone());
            for x in &all {
                if x.contains('-') {
                    let c = camel_case(x);
                    if c != key && !list.contains(&c) {
                        list.push(c.clone());
                        p.new_aliases.set(&c, true);
                    }
                }
            }
            let mut all: Vec<String> = list.clone();
            all.push(key.clone());
            for x in &all {
                if x.chars().count() > 1 && x.bytes().any(|b| b.is_ascii_uppercase()) {
                    let c = decamelize(x);
                    if c != key && !list.contains(&c) {
                        list.push(c.clone());
                        p.new_aliases.set(&c, true);
                    }
                }
            }
            p.aliases.set(&key, list.clone());
            for x in &list {
                let mut l = vec![key.clone()];
                l.extend(list.iter().filter(|y| *y != x).cloned());
                p.aliases.set(x, l);
            }
        }
    }
    // Default values apply to every alias.
    for key in p.defaults.keys() {
        let value = p.defaults.get(&key).cloned().expect("listed key");
        for alias in p.aliases.get(&key).cloned().unwrap_or_default() {
            p.defaults.set(&alias, value.clone());
        }
    }

    let mut not_flags: Vec<String> = Vec::new();
    let mut i = 0;
    const DASH: u16 = b'-' as u16;
    const EQ: u16 = b'=' as u16;
    const DOT: u16 = b'.' as u16;
    let alpha = |c: u16| c < 0x80 && (c as u8).is_ascii_alphabetic();
    let word = |c: u16| c < 0x80 && ((c as u8).is_ascii_alphanumeric() || c == b'_' as u16);
    while i < args.len() {
        let arg = args[i].as_str();
        let a: Vec<u16> = arg.encode_utf16().collect();
        let s = |from: usize, to: usize| js_string(&a[from.min(a.len())..to.min(a.len())]);
        let upto_lt = |from: usize| a[from..].iter().position(|c| line_terminator(*c)).map_or(a.len(), |j| from + j);
        let lead = a.iter().take_while(|c| **c == DASH).count();
        let next = args.get(i + 1).map(String::as_str);
        if lead >= 3 && (a.len() == lead || a[lead] == EQ) {
            // ---, ---=, ----: options without a name.
            p.push_positional(arg);
        } else if arg.starts_with("--") && eq_after(&a, 2, 3) {
            // --key=value
            let (key, value) = if a[2] != EQ {
                let e = (2..a.len()).find(|&j| a[j] == EQ).expect("checked");
                (s(2, e), s(e + 1, a.len()))
            } else {
                ("-".to_string(), s(3, a.len()))
            };
            if p.check(&key, Flag::Array) {
                i = p.eat_array(i, &key, args, Some(value));
            } else {
                p.set_arg(&key, V::Str(value), true);
            }
        } else if arg.starts_with("--no-") && a.len() > 5 && !line_terminator(a[5]) {
            let key = s(5, upto_lt(5));
            let v = if p.check(&key, Flag::Array) { V::Arr(vec![V::Bool(false)]) } else { V::Bool(false) };
            p.set_arg(&key, v, false);
        } else if arg.starts_with("--") && a.len() > 2 && !line_terminator(a[2]) {
            let key = s(2, upto_lt(2));
            if p.check(&key, Flag::Array) {
                i = p.eat_array(i, &key, args, None);
            } else if (next.is_some_and(|n| !n.starts_with('-') || negative(n)) && !p.check(&key, Flag::Bool))
                || matches!(next, Some("true" | "false"))
            {
                // A value, or `true`/`false` for a boolean.
                p.set_arg(&key, V::s(next.expect("checked")), false);
                i += 1;
            } else {
                let d = p.default_value(&key);
                p.set_arg(&key, d, false);
            }
        } else if a.len() >= 4 && a[0] == DASH && !line_terminator(a[1]) && a[2] == DOT && eq_after(&a, 3, 4) {
            // -a.b=value
            if a[1] != EQ {
                let e = (1..a.len()).find(|&j| a[j] == EQ).expect("checked");
                let key = s(1, e);
                p.set_arg(&key, V::Str(s(e + 1, a.len())), false);
            }
        } else if a.len() >= 4 && a[0] == DASH && !line_terminator(a[1]) && a[2] == DOT && !line_terminator(a[3]) && !negative(arg) {
            // -a.b value
            let key = s(1, upto_lt(2));
            if next.is_some_and(|n| !n.starts_with('-')) && !p.check(&key, Flag::Bool) {
                p.set_arg(&key, V::s(next.expect("checked")), false);
                i += 1;
            } else {
                let d = p.default_value(&key);
                p.set_arg(&key, d, false);
            }
        } else if a.len() >= 2 && a[0] == DASH && a[1] != DASH && !negative(arg) {
            // -abc, -n10, -n=10 (`arg.slice(1, -1).split("")`: code units)
            let letters = &a[1..a.len() - 1];
            let mut broken = false;
            let mut j = 0;
            while j < letters.len() {
                let rest = s(j + 2, a.len());
                let letter = js_string(&letters[j..j + 1]);
                if letters.get(j + 1) == Some(&EQ) {
                    let value = s(j + 3, a.len());
                    if p.check(&letter, Flag::Array) {
                        i = p.eat_array(i, &letter, args, Some(value));
                    } else {
                        p.set_arg(&letter, V::Str(value), false);
                    }
                    broken = true;
                    break;
                }
                if rest == "-" {
                    p.set_arg(&letter, V::Str(rest), false);
                    j += 1;
                    continue;
                }
                if alpha(letters[j]) && short_number(&rest) && !p.check(&rest, Flag::Bool) {
                    p.set_arg(&letter, V::Str(rest), false);
                    broken = true;
                    break;
                }
                if letters.get(j + 1).is_some_and(|c| !word(*c)) {
                    p.set_arg(&letter, V::Str(rest), false);
                    broken = true;
                    break;
                }
                let d = p.default_value(&letter);
                p.set_arg(&letter, d, false);
                j += 1;
            }
            let key = js_string(&a[a.len() - 1..]);
            if !broken && key != "-" {
                if p.check(&key, Flag::Array) {
                    i = p.eat_array(i, &key, args, None);
                } else if (next.is_some_and(|n| !option_like(n) || negative(n)) && !p.check(&key, Flag::Bool))
                    || matches!(next, Some("true" | "false"))
                {
                    p.set_arg(&key, V::s(next.expect("checked")), false);
                    i += 1;
                } else {
                    let d = p.default_value(&key);
                    p.set_arg(&key, d, false);
                }
            }
        } else if a.len() == 2 && a[0] == DASH && (b'0' as u16..=b'9' as u16).contains(&a[1]) && p.check(&s(1, 2), Flag::Bool) {
            let key = s(1, 2);
            let d = p.default_value(&key);
            p.set_arg(&key, d, false);
        } else if arg == "--" {
            not_flags = args[i + 1..].to_vec();
            break;
        } else {
            p.push_positional(arg);
        }
        i += 1;
    }

    // applyDefaultsAndAliases(argv, flags.aliases, defaults, true)
    for key in p.defaults.keys() {
        if p.has_key(&split(&key)) {
            continue;
        }
        let value = p.defaults.get(&key).cloned().expect("listed key");
        p.set_key(&split(&key), value.clone());
        for x in p.aliases.get(&key).cloned().unwrap_or_default() {
            if p.has_key(&split(&x)) {
                continue;
            }
            p.set_key(&split(&x), value.clone());
        }
    }
    let rest: Vec<V> = not_flags.into_iter().map(V::Str).collect();
    if o.populate_double_dash {
        if !rest.is_empty() {
            p.argv.set("--", V::Arr(rest));
        }
    } else if let Some(V::Arr(u)) = p.argv.get_mut("_") {
        u.extend(rest);
    }
    let mut argv = Obj::default();
    for k in p.argv.keys() {
        argv.set(&k, p.argv.get(&k).cloned().expect("listed key"));
    }
    Detailed { argv, aliases: p.aliases, new_aliases: p.new_aliases }
}

/// A `=` at some index ≥ `min` with no line terminator from `from` up to it
/// (`/^--.+=/` with from 2, min 3).
fn eq_after(a: &[u16], from: usize, min: usize) -> bool {
    for (j, c) in a.iter().enumerate().skip(from) {
        if line_terminator(*c) {
            return false;
        }
        if *c == b'=' as u16 && j >= min {
            return true;
        }
    }
    false
}

/// `/^(-|--)[^-]/`
fn option_like(s: &str) -> bool {
    let b: Vec<char> = s.chars().take(3).collect();
    (b.len() >= 2 && b[0] == '-' && b[1] != '-') || (b.len() >= 3 && b[0] == '-' && b[1] == '-' && b[2] != '-')
}

fn split(key: &str) -> Vec<String> {
    key.split('.').map(str::to_string).collect()
}

#[derive(Clone, Copy)]
enum Flag {
    Array,
    Bool,
    Str,
    Num,
}

impl Parser {
    /// checkAllAliases(key, flag)
    fn check(&self, key: &str, flag: Flag) -> bool {
        let list = match flag {
            Flag::Array => &self.arrays,
            Flag::Bool => &self.bools,
            Flag::Str => &self.strings,
            Flag::Num => &self.numbers,
        };
        list.iter().any(|k| k == key) || self.aliases.get(key).is_some_and(|a| a.iter().any(|x| list.contains(x)))
    }

    fn push_positional(&mut self, arg: &str) {
        let v = self.maybe_coerce_number("_", V::s(arg));
        if let Some(V::Arr(u)) = self.argv.get_mut("_") {
            u.push(v);
        }
    }

    /// defaultValue(key)
    fn default_value(&self, key: &str) -> V {
        if !self.check(key, Flag::Bool) {
            if let Some(d) = self.defaults.get(key) {
                return d.clone();
            }
        }
        if self.check(key, Flag::Str) {
            V::s("")
        } else if self.check(key, Flag::Num) {
            V::Undef
        } else if self.check(key, Flag::Bool) {
            V::Bool(true)
        } else if self.check(key, Flag::Array) {
            V::Arr(Vec::new())
        } else {
            V::Bool(true)
        }
    }

    fn maybe_coerce_number(&self, key: &str, value: V) -> V {
        if !self.parse_positional_numbers && key == "_" {
            return value;
        }
        if !self.check(key, Flag::Str) && !self.check(key, Flag::Bool) && !matches!(value, V::Arr(_)) {
            let should = looks_like_number(&value) && safe_integer(parse_float(&value.to_js_string()).floor());
            if should || (!matches!(value, V::Undef) && self.check(key, Flag::Num)) {
                return V::Num(value.to_js_number());
            }
        }
        value
    }

    fn process_value(&self, key: &str, val: V, strip_quotes: bool) -> V {
        let mut val = val;
        if strip_quotes {
            if let V::Str(s) = &val {
                let c: Vec<char> = s.chars().collect();
                if c.len() >= 2 && (c[0] == '\'' || c[0] == '"') && c[c.len() - 1] == c[0] {
                    val = V::Str(c[1..c.len() - 1].iter().collect());
                }
            }
        }
        if self.check(key, Flag::Bool) {
            if let V::Str(s) = &val {
                val = V::Bool(s == "true");
            }
        }
        match val {
            V::Arr(items) => V::Arr(items.into_iter().map(|v| self.maybe_coerce_number(key, v)).collect()),
            v => self.maybe_coerce_number(key, v),
        }
    }

    fn add_new_alias(&mut self, key: &str, alias: &str) {
        if self.aliases.get(key).is_none_or(Vec::is_empty) {
            self.aliases.set(key, vec![alias.to_string()]);
            self.new_aliases.set(alias, true);
        }
        if self.aliases.get(alias).is_none_or(Vec::is_empty) {
            self.add_new_alias(alias, key);
        }
    }

    fn set_arg(&mut self, key: &str, val: V, strip_quotes: bool) {
        if key.contains('-') {
            let alias = key.split('.').map(camel_case).collect::<Vec<_>>().join(".");
            self.add_new_alias(key, &alias);
        }
        let value = self.process_value(key, val, strip_quotes);
        let split_key = split(key);
        self.set_key(&split_key, value.clone());
        let own = self.aliases.get(key).cloned().unwrap_or_default();
        for x in &own {
            self.set_key(&split(x), value.clone());
        }
        if split_key.len() > 1 {
            for x in self.aliases.get(&split_key[0]).cloned().unwrap_or_default() {
                let mut props = split(&x);
                props.extend(split_key[1..].iter().cloned());
                if !own.contains(&props.join(".")) {
                    self.set_key(&props, value.clone());
                }
            }
        }
    }

    /// hasKey(argv, keys)
    fn has_key(&self, keys: &[String]) -> bool {
        let mut o: &Obj = &self.argv;
        for k in &keys[..keys.len() - 1] {
            // `o = o[key] || {}`, then `typeof o !== 'object'`: only an object
            // can hold the key (an array never holds an option name).
            match o.get(k) {
                Some(V::Obj(inner)) => o = inner,
                _ => return false,
            }
        }
        o.has(&keys[keys.len() - 1])
    }

    /// setKey(argv, keys, value). argv itself has no prototype; the objects
    /// nested in it inherit Object.prototype, whose members (`toString`, …)
    /// yargs-parser then finds where it looks a key up.
    fn set_key(&mut self, keys: &[String], value: V) {
        let sanitize = |k: &str| if k == "__proto__" { "___proto___".to_string() } else { k.to_string() };
        let last = sanitize(&keys[keys.len() - 1]);
        let is_type_array = self.check(&keys.join("."), Flag::Array);
        let last_is_bool = self.check(&last, Flag::Bool);
        let mut o: &mut Obj = &mut self.argv;
        let mut nested = false;
        for k in &keys[..keys.len() - 1] {
            let k = sanitize(k);
            let inherited = nested && !o.has(&k) && proto_member(&k).is_some();
            if inherited {
                o.set(&k, V::Fn(proto_member(&k).expect("checked")));
            } else if o.undefined(&k) {
                o.set(&k, V::Obj(Obj::default()));
            }
            let slot = o.get_mut(&k).expect("set above");
            match &mut *slot {
                V::Obj(_) => {}
                V::Arr(items) => items.push(V::Obj(Obj::default())),
                other => {
                    let prev = std::mem::replace(other, V::Undef);
                    *other = V::Arr(vec![prev, V::Obj(Obj::default())]);
                }
            }
            o = match slot {
                V::Obj(inner) => inner,
                V::Arr(items) => match items.last_mut() {
                    Some(V::Obj(inner)) => inner,
                    _ => unreachable!("pushed an object"),
                },
                _ => unreachable!("an object or an array"),
            };
            nested = true;
        }
        let is_value_array = matches!(value, V::Arr(_));
        let current = match o.get(&last) {
            None if nested => proto_member(&last).map(V::Fn),
            v => v.cloned(),
        };
        let new = if matches!(value, V::Num(n) if n == 1.0) {
            // `value === increment()`: yargs-parser's count marker is the number 1.
            plus_one(current.as_ref().unwrap_or(&V::Undef))
        } else {
            match current {
                Some(V::Arr(mut items)) => {
                    if is_type_array && is_value_array {
                        if let V::Arr(v) = value {
                            items.extend(v);
                        }
                    } else {
                        items.push(value);
                    }
                    V::Arr(items)
                }
                None | Some(V::Undef) if is_type_array => {
                    if is_value_array { value } else { V::Arr(vec![value]) }
                }
                Some(cur) if !matches!(cur, V::Undef) && !last_is_bool => V::Arr(vec![cur, value]),
                _ => value,
            }
        };
        o.set(&last, new);
    }

    /// eatArray(i, key, args, argAfterEqualSign)
    fn eat_array(&mut self, mut i: usize, key: &str, args: &[String], after_eq: Option<String>) -> usize {
        let mut to_set: Vec<V> = Vec::new();
        let next: Option<String> = match &after_eq {
            Some(v) if !v.is_empty() => Some(v.clone()),
            _ => args.get(i + 1).cloned(),
        };
        if self.check(key, Flag::Bool) && !matches!(next.as_deref(), Some("true" | "false")) {
            to_set.push(V::Bool(true));
        } else if next.is_none() || (after_eq.is_none() && next.as_deref().is_some_and(|n| n.starts_with('-') && !negative(n))) {
            if let Some(d) = self.defaults.get(key) {
                if !matches!(d, V::Undef) {
                    to_set = match d.clone() {
                        V::Arr(items) => items,
                        d => vec![d],
                    };
                }
            }
        } else {
            if let Some(v) = &after_eq {
                to_set.push(self.process_value(key, V::s(v), true));
            }
            for (ii, n) in args.iter().enumerate().skip(i + 1) {
                if n.starts_with('-') && !negative(n) {
                    break;
                }
                i = ii;
                to_set.push(self.process_value(key, V::s(n), false));
            }
        }
        self.set_arg(key, V::Arr(to_set), false);
        i
    }
}

// ─────────────────────────────── yargs ───────────────────────────────

/// The help yargs prints at a command level.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Help {
    /// A page of the table (`cli_table::PAGES`), laid out by [`Text::help`].
    Page(u16),
    /// yargs throws a TypeError building it: main() prints [`HELP_CRASH`]
    /// (ts/cli.ts `main().catch`), exit 1.
    Crash,
}

/// A usage error, as ts/cli.ts's `.fail()` prints it: the message
/// (`console.error(msg)`, `null` when yargs gives none), an empty line, and
/// the help of the command level it happened in, then exit 1.
#[derive(Debug)]
pub struct Fail {
    pub message: Option<Msg>,
    pub help: Help,
}

/// Where yargs stopped; see the module documentation.
#[derive(Debug)]
pub enum Outcome {
    /// `--help`: this help on stdout, exit 0.
    Help(Help),
    /// `--version`: the version on stdout, exit 0.
    Version,
    /// A usage error found before the global middleware runs.
    Fail(Fail),
    /// The global middleware runs next, then [`Pending::validate`].
    Pending(Box<Pending>),
}

/// What [`Pending::validate`] found.
#[derive(Debug)]
pub enum Validated {
    /// The command's handler runs with this argv.
    Run(Run),
    /// A usage error (after the global middleware).
    Fail(Fail),
    /// No command was named and nothing failed: yargs does nothing, exit 0.
    Nothing,
    /// yargs throws while it validates (a TypeError): this message, exit 1.
    Crash(&'static str),
}

/// A command handler about to run.
#[derive(Debug)]
pub struct Run {
    /// What the handler gets; `argv._` starts with the commands as typed.
    pub argv: Argv,
}

/// yargs' argv; see the module documentation.
#[derive(Clone, Debug, PartialEq)]
pub struct Argv(pub Map<String, Value>);

impl Argv {
    /// `argv[key]`; `Some(Value::Null)` is `undefined` with the key present.
    pub fn get(&self, key: &str) -> Option<&Value> {
        self.0.get(key)
    }
    /// `key in argv`.
    pub fn has(&self, key: &str) -> bool {
        self.0.contains_key(key)
    }
    /// `argv[key]` when it is a string.
    pub fn str(&self, key: &str) -> Option<&str> {
        self.0.get(key).and_then(Value::as_str)
    }
    /// `argv._`.
    pub fn positionals(&self) -> &[Value] {
        js::array(self.0.get("_"))
    }
}

fn to_argv(o: &Obj) -> Argv {
    Argv(obj_json(o))
}

/// The global middleware is about to run; see the module documentation.
#[derive(Debug)]
pub struct Pending {
    level: &'static Level,
    typed: Vec<String>,
    argv: Obj,
    positional_map: Vec<String>,
    aliases: OMap<Vec<String>>,
    new_aliases: OMap<bool>,
    is_default: bool,
    /// No command was named: the top level validates itself.
    top: bool,
    help: Help,
}

impl Pending {
    /// The argv the global middleware receives: positionals filled, `--`
    /// arguments still apart under `"--"`, `_` all strings.
    pub fn argv(&self) -> Argv {
        to_argv(&self.argv)
    }

    /// The command's level key (`""` when no command was named): the key of
    /// main.rs' NATIVE table.
    pub fn path(&self) -> &'static str {
        self.level.key
    }

    /// The commands as typed (`["ch", "list"]`); a `$0` default adds none.
    pub fn typed(&self) -> &[String] {
        &self.typed
    }

    /// yargs' validation (kRunValidation), then what it does just before
    /// the handler.
    pub fn validate(self) -> Validated {
        match self.finish() {
            Finished::Run(argv) => Validated::Run(Run { argv: to_argv(&argv) }),
            Finished::Fail(message, help) => Validated::Fail(Fail { message, help }),
            Finished::Crash => Validated::Crash(CONFLICTS_CRASH),
            Finished::Nothing => Validated::Nothing,
        }
    }

    fn finish(self) -> Finished {
        match self.check() {
            Ok(()) => {}
            Err(Some(message)) => return Finished::Fail(message, self.help),
            Err(None) => return Finished::Crash,
        }
        if self.top {
            return Finished::Nothing;
        }
        let mut argv = self.argv;
        // kPostProcess: `--` arguments join `_`, then positional numbers.
        if !self.level.populate_double_dash {
            if let Some(V::Arr(rest)) = argv.get("--").cloned() {
                if let Some(V::Arr(u)) = argv.get_mut("_") {
                    u.extend(rest);
                }
                argv.remove("--");
            }
        }
        let list_key = if argv.has("--") && argv.get("--").is_some_and(V::truthy) { "--" } else { "_" };
        if let Some(V::Arr(items)) = argv.get_mut(list_key) {
            for item in items.iter_mut() {
                if looks_like_number(item) && safe_integer(parse_float(&item.to_js_string()).floor()) {
                    *item = V::Num(item.to_js_number());
                }
            }
        }
        Finished::Run(argv)
    }

    /// The first failing check's message (`Some(None)`: the message `null`);
    /// `Err(None)`: yargs would crash.
    fn check(&self) -> Result<(), Option<Option<Msg>>> {
        let level = self.level;
        let argv = &self.argv;
        let commands_len = self.typed.len();
        let underscore: Vec<V> = match argv.get("_") {
            Some(V::Arr(u)) => u.clone(),
            _ => Vec::new(),
        };
        let dashdash = match argv.get("--") {
            Some(V::Arr(d)) => d.len(),
            _ => 0,
        };
        // nonOptionCount
        if let Some(dc) = &level.demand_command {
            let count = (underscore.len() + dashdash) as f64 - commands_len as f64;
            if count < dc.min {
                return Err(Some(demand_message(dc.min_msg, count, dc.min, NOT_ENOUGH)));
            }
            if count > dc.max {
                return Err(Some(demand_message(dc.max_msg, count, dc.max, TOO_MANY)));
            }
        }
        // requiredArguments
        let missing: Vec<(&str, Option<&str>)> = level.demanded.iter().filter(|(k, _)| argv.undefined(k)).map(|(k, m)| (*k, *m)).collect();
        if !missing.is_empty() {
            let mut custom: Vec<&str> = Vec::new();
            for (_, m) in &missing {
                if let Some(m) = m.filter(|m| !m.is_empty()) {
                    if !custom.contains(&m) {
                        custom.push(m);
                    }
                }
            }
            let names = missing.iter().map(|(k, _)| *k).collect::<Vec<_>>().join(", ");
            let custom = if custom.is_empty() { String::new() } else { format!("\n{}", custom.join("\n")) };
            let piece = Piece::N("Missing required argument: %s", "Missing required arguments: %s", missing.len() as f64, vec![format!("{names}{custom}")]);
            return Err(Some(Some(Msg(vec![piece]))));
        }
        // unknownArguments (.strict())
        let command_keys: Vec<&str> = level.commands.iter().flat_map(|c| std::iter::once(c.key).chain(c.aliases.iter().copied())).collect();
        let mut unknown: Vec<String> = Vec::new();
        for key in argv.keys() {
            if ["$0", "--", "_"].contains(&key.as_str()) || self.positional_map.contains(&key) || self.valid_key(&key) {
                continue;
            }
            unknown.push(key);
        }
        if commands_len > 0 || !command_keys.is_empty() || self.is_default {
            for v in underscore.iter().skip(commands_len) {
                let s = v.to_js_string();
                if !command_keys.contains(&s.as_str()) {
                    unknown.push(s);
                }
            }
        }
        let max = level.demand_command.as_ref().map_or(0.0, |d| if d.max == 0.0 { 0.0 } else { d.max });
        let expected = commands_len as f64 + max;
        if expected < underscore.len() as f64 {
            for v in underscore.iter().skip(expected as usize) {
                let s = v.to_js_string();
                if !self.typed.contains(&s) && !unknown.contains(&s) {
                    unknown.push(s);
                }
            }
        }
        if !unknown.is_empty() {
            let list = unknown.iter().map(|s| if js::trim(s).is_empty() { format!("\"{s}\"") } else { lossy(s) }).collect::<Vec<_>>().join(", ");
            let piece = Piece::N("Unknown argument: %s", "Unknown arguments: %s", unknown.len() as f64, vec![list]);
            return Err(Some(Some(Msg(vec![piece]))));
        }
        // limitedChoices
        if !level.choices.is_empty() {
            let mut invalid: Vec<(String, Vec<V>)> = Vec::new();
            for key in argv.keys() {
                if ["$0", "--", "_"].contains(&key.as_str()) {
                    continue;
                }
                let Some((_, choices)) = level.choices.iter().find(|(k, _)| *k == key) else { continue };
                let value = argv.get(&key).expect("listed key");
                let values: Vec<V> = match value {
                    V::Arr(items) => items.clone(),
                    v => vec![v.clone()],
                };
                for v in values {
                    let ok = matches!(&v, V::Str(s) if choices.contains(&s.as_str()));
                    if !ok && !matches!(v, V::Undef) {
                        // `(invalid[key] || []).concat(value)`
                        let add = match v {
                            V::Arr(items) => items,
                            v => vec![v],
                        };
                        match invalid.iter_mut().find(|(k, _)| *k == key) {
                            Some((_, list)) => list.extend(add),
                            None => invalid.push((key.clone(), add)),
                        }
                    }
                }
            }
            if !invalid.is_empty() {
                let mut msg = vec![Piece::S("Invalid values:", Vec::new())];
                for (key, values) in &invalid {
                    let given = values.iter().map(stringify).collect::<Vec<_>>().join(", ");
                    let choices = level.choices.iter().find(|(k, _)| k == key).expect("found above").1;
                    let choices = choices.iter().map(|c| stringify(&V::s(c))).collect::<Vec<_>>().join(", ");
                    msg.push(Piece::Lit("\n  ".into()));
                    msg.push(Piece::S("Argument: %s, Given: %s, Choices: %s", vec![key.clone(), given, choices]));
                }
                return Err(Some(Some(Msg(msg))));
            }
        }
        // conflicting
        for key in argv.keys() {
            if PROTO_KEYS.contains(&key.as_str()) {
                return Err(None);
            }
            let Some((_, others)) = level.conflicts.iter().find(|(k, _)| *k == key) else { continue };
            for other in others.iter() {
                if !other.is_empty() && !argv.undefined(&key) && !argv.undefined(other) {
                    return Err(Some(Some(Msg(vec![Piece::S("Arguments %s and %s are mutually exclusive", vec![key.clone(), other.to_string()])]))));
                }
            }
        }
        Ok(())
    }

    /// isValidAndSomeAliasIsNotNew
    fn valid_key(&self, key: &str) -> bool {
        let Some(aliases) = self.aliases.get(key) else { return false };
        let new_key = self.new_aliases.get(key).copied().unwrap_or(false);
        std::iter::once(key).chain(aliases.iter().map(String::as_str)).any(|a| !self.new_aliases.has(a) || !new_key)
    }
}

enum Finished {
    Run(Obj),
    Fail(Option<Msg>, Help),
    Nothing,
    Crash,
}

const NOT_ENOUGH: &str = "Not enough non-option arguments: got %s, need at least %s";
const TOO_MANY: &str = "Too many non-option arguments: got %s, maximum of %s";

/// What JavaScriptCore says when yargs' conflicts check reaches a key that
/// names an Object.prototype member (`conflicting[key].forEach(…)`). No
/// command line gets there: `.strict()` refuses such a key first.
const CONFLICTS_CRASH: &str = "conflicting[key].forEach is not a function. (In 'conflicting[key].forEach', 'conflicting[key].forEach' is undefined)";

fn demand_message(custom: Option<&str>, count: f64, bound: f64, default: &'static str) -> Option<Msg> {
    match custom {
        Some("") => None,
        Some(m) => {
            let m = m.replace("$0", &js::num_to_string(count));
            Some(Msg::lit(m.replacen("$1", &js::num_to_string(bound), 1)))
        }
        None => Some(Msg(vec![Piece::N(default, default, count, vec![js::num_to_string(count), js::num_to_string(bound)])])),
    }
}

/// The help page of a command path as typed (`"ch ls"`), if the table has
/// it; `hidden`: with the hidden options shown.
pub fn help_page(typed: &[String], hidden: bool) -> Option<u16> {
    let key = typed.join(" ");
    let find = |t: &[(&str, u16)]| t.binary_search_by(|(k, _)| (*k).cmp(key.as_str())).ok().map(|i| t[i].1);
    if hidden {
        if let Some(p) = find(HELP_HIDDEN) {
            return Some(p);
        }
    }
    find(HELP)
}

/// The help yargs prints here.
fn help_for(level: &Level, typed: &[String], argv: &Obj, new_aliases: &OMap<bool>) -> Help {
    // yargs throws a TypeError building help when an unknown option
    // camel-cased to an Object.prototype member (its `options.alias[key]`).
    if new_aliases.0.iter().any(|(k, _)| PROTO_KEYS.contains(&k.as_str())) {
        return Help::Crash;
    }
    // `argv[showHiddenOpt]` shows them; below the top level yargs has lost
    // that option's name, so it is `argv["undefined"]` there.
    let show_hidden = if level.key.is_empty() { "show-hidden" } else { "undefined" };
    let hidden = !level.hidden.is_empty() && argv.get(show_hidden).is_some_and(V::truthy);
    Help::Page(help_page(typed, hidden).unwrap_or(0))
}

struct Ctx<'a> {
    args: &'a [String],
    typed: Vec<String>,
}

enum Step {
    Done(Outcome),
    /// A command level parsed without stopping: its argv and parse.
    Parsed(Detailed),
}

/// Read a command line (the arguments after `slack`, as ts/cli.ts gets
/// them) as yargs does.
pub fn parse(args: &[String]) -> Outcome {
    let mut ctx = Ctx { args, typed: Vec::new() };
    match run_level(&mut ctx, &LEVELS[0], 0) {
        Step::Done(o) => o,
        Step::Parsed(d) => {
            // The top level with no command: the middleware, then validation.
            let help = help_for(&LEVELS[0], &[], &d.argv, &d.new_aliases);
            Outcome::Pending(Box::new(Pending {
                level: &LEVELS[0],
                typed: Vec::new(),
                argv: d.argv,
                positional_map: Vec::new(),
                aliases: d.aliases,
                new_aliases: d.new_aliases,
                is_default: false,
                top: true,
                help,
            }))
        }
    }
}

/// kRunYargsParserAndExecuteCommands for one level.
fn run_level(ctx: &mut Ctx, level: &'static Level, command_index: usize) -> Step {
    let mut d = parse_args(ctx.args, &ParserOpts::of(level, true, false));
    let mut help_set = false;
    let mut version_set = false;
    for key in d.argv.keys() {
        let v = d.argv.get(&key).expect("listed key");
        if key == "help" && v.truthy() {
            help_set = true;
        } else if key == "version" && v.truthy() {
            version_set = true;
        }
    }
    d.argv.set("$0", V::s("slack"));
    if let Some(V::Arr(u)) = d.argv.get_mut("_") {
        if u.last().is_some_and(|v| v.to_js_string() == "help") {
            u.pop();
            help_set = true;
        }
    }
    let underscore: Vec<String> = match d.argv.get("_") {
        Some(V::Arr(u)) => u.iter().map(V::to_js_string).collect(),
        _ => Vec::new(),
    };
    if !underscore.is_empty() && !level.commands.is_empty() {
        if let Some(word) = underscore.get(command_index) {
            if let Some(c) = level.commands.iter().find(|c| c.key == word || c.aliases.contains(&word.as_str())) {
                return run_command(ctx, c, Some(word.clone()), command_index + 1);
            }
        }
    }
    if let Some(i) = level.default_command.filter(|_| !help_set) {
        return run_command(ctx, &level.commands[i], None, 0);
    }
    if help_set {
        return Step::Done(Outcome::Help(help_for(level, &ctx.typed, &d.argv, &d.new_aliases)));
    }
    if version_set {
        return Step::Done(Outcome::Version);
    }
    Step::Parsed(d)
}

/// runCommand: the command's level, then its positionals.
fn run_command(ctx: &mut Ctx, command: &'static Command, typed: Option<String>, command_index: usize) -> Step {
    let is_default = typed.is_none();
    if let Some(t) = typed {
        ctx.typed.push(t);
    }
    let level = &LEVELS[command.level];
    let d = match run_level(ctx, level, command_index) {
        Step::Done(o) => return Step::Done(o),
        Step::Parsed(d) => d,
    };
    let Detailed { mut argv, aliases, new_aliases } = d;
    let help = help_for(level, &ctx.typed, &argv, &new_aliases);
    // populatePositionals
    let commands_len = ctx.typed.len();
    let mut rest: Vec<V> = match argv.get("_") {
        Some(V::Arr(u)) => u.iter().skip(commands_len).cloned().collect(),
        _ => Vec::new(),
    };
    if rest.len() < command.demanded.len() {
        let (got, need) = (rest.len().to_string(), command.demanded.len().to_string());
        let message = Msg(vec![Piece::N(NOT_ENOUGH, NOT_ENOUGH, rest.len() as f64, vec![got, need])]);
        return Step::Done(Outcome::Fail(Fail { message: Some(message), help }));
    }
    let mut positional_map: Vec<(String, Vec<String>)> = Vec::new();
    for p in command.demanded.iter().chain(command.optional.iter()) {
        let name = p.names[0].to_string();
        if p.variadic {
            positional_map.push((name, rest.drain(..).map(|v| v.to_js_string()).collect()));
        } else if !rest.is_empty() {
            positional_map.push((name, vec![rest.remove(0).to_js_string()]));
        }
    }
    let mut underscore: Vec<V> = ctx.typed.iter().map(|t| V::s(t)).collect();
    underscore.extend(rest.into_iter().map(|v| V::Str(v.to_js_string())));
    argv.set("_", V::Arr(underscore));
    let mut positional_keys: Vec<String> = positional_map.iter().map(|(k, _)| k.clone()).collect();
    // postProcessPositionals: the positionals parsed again as `--name value`.
    let mut unparsed: Vec<String> = Vec::new();
    for (k, values) in &positional_map {
        for v in values {
            unparsed.push(format!("--{k}"));
            unparsed.push(v.clone());
        }
    }
    if !unparsed.is_empty() {
        let mut o = ParserOpts::of(level, false, true);
        let mut defaults = OMap::default();
        let mut extra_alias: Vec<(String, Vec<String>)> = Vec::new();
        for p in command.demanded.iter().chain(command.optional.iter()) {
            if p.variadic {
                o.array.push(p.names[0].to_string());
                defaults.set(p.names[0], V::Arr(Vec::new()));
            }
            extra_alias.push((p.names[0].to_string(), p.names[1..].iter().map(|s| s.to_string()).collect()));
        }
        for (k, v) in o.defaults.0.drain(..) {
            defaults.set(&k, v);
        }
        o.defaults = defaults;
        for (k, extra) in extra_alias {
            let mut list = o.alias.get(&k).cloned().unwrap_or_default();
            list.extend(extra);
            o.alias.set(&k, list);
        }
        let parsed = parse_args(&unparsed, &o);
        let mut keys_with_aliases = positional_keys.clone();
        for k in &positional_keys {
            keys_with_aliases.extend(parsed.aliases.get(k).cloned().unwrap_or_default());
        }
        for key in parsed.argv.keys() {
            if !keys_with_aliases.contains(&key) {
                continue;
            }
            let value = parsed.argv.get(&key).cloned().expect("listed key");
            if !positional_keys.contains(&key) {
                positional_keys.push(key.clone());
            }
            let defaulted = level.defaults.iter().any(|(k, _)| *k == key || *k == camel_case(&key));
            let both = argv.get(&key).cloned();
            match both {
                Some(cur) if !defaulted && (matches!(cur, V::Arr(_)) || matches!(value, V::Arr(_))) => {
                    let mut items = match cur {
                        V::Arr(items) => items,
                        v => vec![v],
                    };
                    match value {
                        V::Arr(v) => items.extend(v),
                        v => items.push(v),
                    }
                    argv.set(&key, V::Arr(items));
                }
                _ => argv.set(&key, value),
            }
        }
    }
    Step::Done(Outcome::Pending(Box::new(Pending {
        level,
        typed: ctx.typed.clone(),
        argv,
        positional_map: positional_keys,
        aliases,
        new_aliases,
        is_default,
        top: false,
        help,
    })))
}

/// The argv a command's handler gets for this command line, when the global
/// middleware lets it through and yargs finds nothing wrong.
#[cfg(test)]
pub fn handler_argv(args: &[&str]) -> Option<Argv> {
    let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
    match parse(&args) {
        Outcome::Pending(p) => match p.validate() {
            Validated::Run(run) => Some(run.argv),
            _ => None,
        },
        _ => None,
    }
}

#[cfg(test)]
mod tests;
