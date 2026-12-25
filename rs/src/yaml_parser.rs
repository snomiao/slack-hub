//! bun 1.4.0's YAML parser (src/parsers/yaml.rs at bun-v1.4.0, MIT), the one
//! `Bun.YAML.parse` runs, ported to read UTF-8 text into a graph of nodes.
//!
//! The port keeps bun's scanner and parser step for step, so what it accepts,
//! what it makes of it and which error stops it are bun's; rs/src/yaml.rs
//! turns the nodes into the values `Bun.YAML.parse` returns. Left out: the
//! UTF-16 and Latin-1 inputs (a string read from a file reaches bun as
//! UTF-8), source locations (no message names one), and bun's stack check,
//! which is a depth limit here (`MAX_DEPTH`).
//!
//! Each function carries bun's name; comments are bun's where they explain a
//! rule of the YAML spec.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

/// Why bun stopped. `message` is the text after `YAML Parse error: `.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParseError {
    OutOfMemory,
    UnexpectedToken,
    InvalidDirective,
    UnexpectedCharacter,
    TabIndentation,
    UnresolvedTagHandle,
    UnresolvedAlias,
    MultilineImplicitKey,
    MultipleAnchors,
    MultipleTags,
    UnexpectedDocumentStart,
    UnexpectedDocumentEnd,
    MultipleYamlDirectives,
    StackOverflow,
    ExcessiveAliasing,
    CyclicMerge,
}

impl ParseError {
    /// ParseResultError.addToLog's text (`UnexpectedCharacter` at the end of
    /// the input is reported as an unexpected EOF, as bun's fromParseError does).
    pub fn message(self, at_eof: bool) -> &'static str {
        match self {
            ParseError::OutOfMemory => "Out of memory",
            ParseError::StackOverflow => "Maximum call stack size exceeded.",
            ParseError::UnexpectedToken => "Unexpected token",
            ParseError::UnexpectedCharacter if at_eof => "Unexpected EOF",
            ParseError::UnexpectedCharacter => "Unexpected character",
            ParseError::TabIndentation => "Tab characters cannot be used as indentation",
            ParseError::InvalidDirective => "Invalid directive",
            ParseError::UnresolvedTagHandle => "Unresolved tag handle",
            ParseError::UnresolvedAlias => "Unresolved alias",
            ParseError::MultilineImplicitKey => "Multiline implicit key",
            ParseError::MultipleAnchors => "Multiple anchors",
            ParseError::MultipleTags => "Multiple tags",
            ParseError::UnexpectedDocumentStart => "Unexpected document start",
            ParseError::UnexpectedDocumentEnd => "Unexpected document end",
            ParseError::MultipleYamlDirectives => "Multiple YAML directives",
            ParseError::ExcessiveAliasing => "Excessive aliasing",
            ParseError::CyclicMerge => "Merge key cannot reference an enclosing node",
        }
    }
}

/// How deep `parse_node` may recurse: bun's limit is its stack's, this one a
/// count that keeps the binary's stack (1 MB on Windows) safe.
pub const MAX_DEPTH: usize = 200;

/// A node of the graph: an index into `Parser::nodes`. Scalars are values; a
/// sequence or a mapping is one node however many aliases point at it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Expr(pub usize);

#[derive(Clone, Copy, Debug)]
pub struct Prop {
    pub key: Expr,
    pub value: Expr,
}

#[derive(Clone, Debug)]
pub enum Node {
    Null,
    Bool(bool),
    Num(f64),
    /// UTF-8 (from UTF-8 input and escapes that encode whole code points).
    Str(Vec<u8>),
    Arr(Vec<Expr>),
    Obj(Vec<Prop>),
}

/// The documents of a stream and the nodes they point into.
pub struct Stream {
    pub nodes: Vec<Node>,
    pub docs: Vec<Expr>,
}

/// Parses `input`; `Err` carries the error and whether bun reports it at the
/// end of the input.
pub fn parse(input: &[u8]) -> Result<Stream, (ParseError, bool)> {
    let mut p = Parser::init(input);
    match p.parse() {
        Ok(docs) => Ok(Stream { nodes: p.nodes, docs }),
        Err(e) => {
            let at_eof = e == ParseError::UnexpectedCharacter && p.pos >= p.input.len();
            Err((e, at_eof))
        }
    }
}

// ─────────────────────────────────── Context ───────────────────────────────────

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Context {
    BlockOut,
    BlockIn,
    FlowIn,
    FlowKey,
}

struct ContextStack {
    list: Vec<Context>,
}

impl ContextStack {
    fn set(&mut self, context: Context) {
        self.list.push(context);
    }

    fn unset(&mut self, context: Context) {
        let prev = self.list.pop();
        debug_assert!(prev == Some(context));
    }

    fn get(&self) -> Context {
        // top level context is always BLOCK-OUT
        self.list.last().copied().unwrap_or(Context::BlockOut)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Chomp {
    /// '-': remove all trailing newlines
    Strip,
    /// '': exclude the last trailing newline (default)
    Clip,
    /// '+': include all trailing newlines
    Keep,
}

/// Indents, positions and lines are plain counts.
type Indent = usize;
type Pos = usize;
type Line = usize;

// ──────────────────────────────── characters ────────────────────────────────

fn is_ns_dec_digit(c: u8) -> bool {
    c.is_ascii_digit()
}

fn is_ns_hex_digit(c: u8) -> bool {
    c.is_ascii_hexdigit()
}

fn is_ns_word_char(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'-'
}

/// ns-char over UTF-8 bytes, as bun has it: every byte of a multi-byte
/// character counts.
fn is_ns_char(c: u8) -> bool {
    matches!(c, 0x21..=0x7E | 0x80..=0xFF)
}

/// `None` if not a tag char, else its length.
fn is_ns_tag_char(cs: &[u8]) -> Option<usize> {
    let &c0 = cs.first()?;
    match c0 {
        b'#' | b';' | b'/' | b'?' | b':' | b'@' | b'&' | b'=' | b'+' | b'$' | b'_' | b'.' | b'~' | b'*' | b'\'' | b'(' | b')' => Some(1),
        b'!' | b',' | b'[' | b']' | b'{' | b'}' => None,
        _ => {
            if c0 == b'%' && cs.len() > 2 && is_ns_hex_digit(cs[1]) && is_ns_hex_digit(cs[2]) {
                return Some(3);
            }
            is_ns_word_char(c0).then_some(1)
        }
    }
}

fn is_b_char(c: u8) -> bool {
    c == b'\n' || c == b'\r'
}

fn is_s_white(c: u8) -> bool {
    c == b' ' || c == b'\t'
}

fn is_c_flow_indicator(c: u8) -> bool {
    matches!(c, b',' | b'[' | b']' | b'{' | b'}')
}

fn is_ns_uri_char(cs: &[u8]) -> bool {
    let Some(&c0) = cs.first() else { return false };
    match c0 {
        b'#' | b';' | b'/' | b'?' | b':' | b'@' | b'&' | b'=' | b'+' | b'$' | b',' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')' | b'[' | b']' => true,
        _ => {
            if c0 == b'%' && cs.len() > 2 && is_ns_hex_digit(cs[1]) && is_ns_hex_digit(cs[2]) {
                return true;
            }
            is_ns_word_char(c0)
        }
    }
}

fn is_ns_anchor_char(c: u8) -> bool {
    is_ns_char(c) && !is_c_flow_indicator(c)
}

// ───────────────────────────────── strings ─────────────────────────────────

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct StringRange {
    off: Pos,
    end: Pos,
}

impl StringRange {
    fn is_empty(&self) -> bool {
        self.off == self.end
    }

    fn len(&self) -> usize {
        self.end - self.off
    }

    fn slice<'i>(&self, input: &'i [u8]) -> &'i [u8] {
        &input[self.off..self.end]
    }
}

#[derive(Clone, Debug)]
enum YamlString {
    Range(StringRange),
    List(Vec<u8>),
}

impl YamlString {
    fn len(&self) -> usize {
        match self {
            YamlString::Range(r) => r.len(),
            YamlString::List(l) => l.len(),
        }
    }
}

enum Whitespace {
    Source { pos: Pos, unit: u8 },
    New(u8),
}

/// Plain-scalar string builder.
struct StringBuilder {
    whitespace_buf: Vec<Whitespace>,
    str: YamlString,
}

impl StringBuilder {
    fn new() -> Self {
        StringBuilder { whitespace_buf: Vec::new(), str: YamlString::Range(StringRange { off: 0, end: 0 }) }
    }

    fn push_source(&mut self, input: &[u8], pos: Pos) {
        match &mut self.str {
            YamlString::Range(range) => {
                if range.is_empty() {
                    range.off = pos;
                    range.end = pos;
                }
                debug_assert!(range.end == pos);
                range.end = pos + 1;
            }
            YamlString::List(list) => list.push(input[pos]),
        }
    }

    fn append_source(&mut self, input: &[u8], unit: u8, pos: Pos) {
        self.drain_whitespace(input);
        assert!(input[pos] == unit);
        self.push_source(input, pos);
    }

    fn drain_whitespace(&mut self, input: &[u8]) {
        let buf = std::mem::take(&mut self.whitespace_buf);
        for ws in &buf {
            match ws {
                Whitespace::Source { pos, unit } => {
                    assert!(input[*pos] == *unit);
                    self.push_source(input, *pos);
                }
                Whitespace::New(unit) => match &mut self.str {
                    YamlString::Range(range) => {
                        let mut list = Vec::with_capacity(range.len() + 1);
                        list.extend_from_slice(range.slice(input));
                        list.push(*unit);
                        self.str = YamlString::List(list);
                    }
                    YamlString::List(list) => list.push(*unit),
                },
            }
        }
        let mut buf = buf;
        buf.clear();
        self.whitespace_buf = buf;
    }

    /// Discards pending (not yet drained) whitespace.
    fn clear_whitespace(&mut self) {
        self.whitespace_buf.clear();
    }

    fn append_source_whitespace(&mut self, unit: u8, pos: Pos) {
        self.whitespace_buf.push(Whitespace::Source { unit, pos });
    }

    fn append_whitespace(&mut self, unit: u8) {
        self.whitespace_buf.push(Whitespace::New(unit));
    }

    fn append_whitespace_n_times(&mut self, unit: u8, n: usize) {
        for _ in 0..n {
            self.whitespace_buf.push(Whitespace::New(unit));
        }
    }

    fn append_expected_source_slice(&mut self, input: &[u8], off: Pos, end: Pos, expected: &[u8]) {
        self.drain_whitespace(input);
        assert!(&input[off..end] == expected);
        match &mut self.str {
            YamlString::Range(range) => {
                if range.is_empty() {
                    range.off = off;
                    range.end = off;
                }
                debug_assert!(range.end == off);
                range.end = end;
            }
            YamlString::List(list) => list.extend_from_slice(&input[off..end]),
        }
    }

    fn len(&self) -> usize {
        self.str.len()
    }
}

// ───────────────────────────── the scalar resolver ─────────────────────────────

#[derive(Clone, Copy, PartialEq, Eq)]
enum FirstChar {
    Positive,
    Negative,
    Dot,
    Other,
}

struct ScalarResolverCtx {
    str_builder: StringBuilder,
    resolved: bool,
    scalar: Option<NodeScalar>,
    tag: NodeTag,
    resolved_scalar_len: usize,
    start: Pos,
    line: Line,
    line_indent: Indent,
    multiline: bool,
}

impl ScalarResolverCtx {
    fn done(self) -> Token {
        let scalar_str = self.str_builder.str;
        let data = match self.scalar {
            Some(scalar) if scalar_str.len() == self.resolved_scalar_len => scalar,
            // the first characters resolved to something but there were more
            // characters afterwards
            _ => NodeScalar::String(scalar_str),
        };
        Token {
            start: self.start,
            indent: self.line_indent,
            line: self.line,
            data: TokenData::Scalar(TokenScalar { data, style: ScalarStyle::Plain { multiline: self.multiline } }),
        }
    }

    fn check_append(&mut self, parser: &Parser) {
        if self.str_builder.len() == 0 {
            self.line_indent = parser.line_indent;
            self.line = parser.line;
        } else if self.line != parser.line {
            self.multiline = true;
        }
    }

    fn append_source(&mut self, parser: &Parser, unit: u8, pos: Pos) {
        self.check_append(parser);
        self.str_builder.append_source(parser.input, unit, pos);
    }

    fn append_source_whitespace(&mut self, unit: u8, pos: Pos) {
        self.str_builder.append_source_whitespace(unit, pos);
    }

    /// may or may not contain whitespace
    fn append_unknown_source_slice(&mut self, parser: &Parser, off: Pos, end: Pos) {
        for pos in off..end {
            let unit = parser.input[pos];
            match unit {
                b' ' | b'\t' | b'\r' | b'\n' => self.str_builder.append_source_whitespace(unit, pos),
                _ => {
                    self.check_append(parser);
                    self.str_builder.append_source(parser.input, unit, pos);
                }
            }
        }
    }

    fn append_whitespace(&mut self, unit: u8) {
        self.str_builder.append_whitespace(unit);
    }

    fn append_whitespace_n_times(&mut self, unit: u8, n: usize) {
        if n == 0 {
            return;
        }
        self.str_builder.append_whitespace_n_times(unit, n);
    }

    fn resolve(&mut self, input: &[u8], scalar: NodeScalar, off: Pos, text: &[u8]) {
        self.str_builder.append_expected_source_slice(input, off, off + text.len(), text);
        self.resolved = true;
        let keep = match self.tag {
            NodeTag::None => true,
            // always becomes string
            NodeTag::NonSpecific | NodeTag::Str | NodeTag::Verbatim | NodeTag::Unknown => false,
            NodeTag::Bool => matches!(scalar, NodeScalar::Boolean(_)),
            NodeTag::Int | NodeTag::Float => matches!(scalar, NodeScalar::Number(_)),
            NodeTag::Null => matches!(scalar, NodeScalar::Null),
        };
        if keep {
            self.resolved_scalar_len = self.str_builder.len();
            self.scalar = Some(scalar);
        }
    }

    fn try_resolve_number(&mut self, parser: &mut Parser, first_char: FirstChar) {
        let nan = f64::NAN;
        let inf = f64::INFINITY;
        let input = parser.input;

        match first_char {
            FirstChar::Dot => match parser.next() {
                b'n' => {
                    let n_start = parser.pos;
                    parser.inc(1);
                    if parser.remain_starts_with(b"an") {
                        self.resolve(input, NodeScalar::Number(nan), n_start, b"nan");
                        parser.inc(2);
                        return;
                    }
                    self.append_source(parser, b'n', n_start);
                    return;
                }
                b'N' => {
                    let n_start = parser.pos;
                    parser.inc(1);
                    if parser.remain_starts_with(b"aN") {
                        self.resolve(input, NodeScalar::Number(nan), n_start, b"NaN");
                        parser.inc(2);
                        return;
                    }
                    if parser.remain_starts_with(b"AN") {
                        self.resolve(input, NodeScalar::Number(nan), n_start, b"NAN");
                        parser.inc(2);
                        return;
                    }
                    self.append_source(parser, b'N', n_start);
                    return;
                }
                b'i' => {
                    let i_start = parser.pos;
                    parser.inc(1);
                    if parser.remain_starts_with(b"nf") {
                        self.resolve(input, NodeScalar::Number(inf), i_start, b"inf");
                        parser.inc(2);
                        return;
                    }
                    self.append_source(parser, b'i', i_start);
                    return;
                }
                b'I' => {
                    let i_start = parser.pos;
                    parser.inc(1);
                    if parser.remain_starts_with(b"nf") {
                        self.resolve(input, NodeScalar::Number(inf), i_start, b"Inf");
                        parser.inc(2);
                        return;
                    }
                    if parser.remain_starts_with(b"NF") {
                        self.resolve(input, NodeScalar::Number(inf), i_start, b"INF");
                        parser.inc(2);
                        return;
                    }
                    self.append_source(parser, b'I', i_start);
                    return;
                }
                _ => {}
            },
            FirstChar::Negative | FirstChar::Positive => {
                if parser.next() == b'.' && matches!(parser.peek(1), b'i' | b'I') {
                    let dot = parser.pos;
                    self.append_source(parser, b'.', dot);
                    parser.inc(1);
                    let signed = if first_char == FirstChar::Negative { -inf } else { inf };
                    match parser.next() {
                        b'i' => {
                            let i_start = parser.pos;
                            parser.inc(1);
                            if parser.remain_starts_with(b"nf") {
                                self.resolve(input, NodeScalar::Number(signed), i_start, b"inf");
                                parser.inc(2);
                                return;
                            }
                            self.append_source(parser, b'i', i_start);
                            return;
                        }
                        b'I' => {
                            let i_start = parser.pos;
                            parser.inc(1);
                            if parser.remain_starts_with(b"nf") {
                                self.resolve(input, NodeScalar::Number(signed), i_start, b"Inf");
                                parser.inc(2);
                                return;
                            }
                            if parser.remain_starts_with(b"NF") {
                                self.resolve(input, NodeScalar::Number(signed), i_start, b"INF");
                                parser.inc(2);
                                return;
                            }
                            self.append_source(parser, b'I', i_start);
                            return;
                        }
                        _ => return,
                    }
                }
            }
            FirstChar::Other => {}
        }

        let start = parser.pos;

        let mut decimal = parser.next() == b'.';
        let (mut x, mut o, mut e, mut minus, mut hex) = (false, false, false, false, false);

        // For Negative/Positive the sign was consumed by the caller; the
        // first body char (digit or `.`) is at `pos`. For Other/Dot the caller
        // left `pos` at the first body char too. Either way, advance past it
        // so the loop starts at the second body char with the
        // `decimal`/digit flags already reflecting the first.
        if !matches!(first_char, FirstChar::Negative | FirstChar::Positive) || decimal {
            parser.inc(1);
        }

        let mut first = true;
        let mut c = parser.next();
        let (end, valid) = loop {
            match c {
                // can only be valid if it ends on ' ', '\t', eof, '\n', '\r', ':'
                b' ' | b'\t' | 0 | b'\n' | b'\r' | b':' => {
                    if first && matches!(first_char, FirstChar::Positive | FirstChar::Negative) {
                        break (parser.pos, false);
                    }
                    break (parser.pos, true);
                }
                b',' | b']' | b'}' => match parser.context.get() {
                    // it's valid for ',' ']' '}' to end the scalar in flow context
                    Context::FlowIn | Context::FlowKey => break (parser.pos, true),
                    Context::BlockIn | Context::BlockOut => break (parser.pos, false),
                },
                b'0' => {
                    let was_first = first;
                    first = false;
                    parser.inc(1);
                    if was_first {
                        match parser.next() {
                            b'b' | b'B' => break (parser.pos, false),
                            n => {
                                c = n;
                                continue;
                            }
                        }
                    }
                    c = parser.next();
                }
                b'1'..=b'9' => {
                    first = false;
                    parser.inc(1);
                    c = parser.next();
                }
                b'e' | b'E' => {
                    first = false;
                    if e {
                        hex = true;
                    }
                    e = true;
                    parser.inc(1);
                    c = parser.next();
                }
                b'a'..=b'd' | b'f' | b'A'..=b'D' | b'F' => {
                    hex = true;
                    if first && (c == b'b' || c == b'B') {
                        break (parser.pos, false);
                    }
                    first = false;
                    parser.inc(1);
                    c = parser.next();
                }
                b'x' => {
                    first = false;
                    if x {
                        break (parser.pos, false);
                    }
                    x = true;
                    parser.inc(1);
                    c = parser.next();
                }
                b'o' => {
                    first = false;
                    if o {
                        break (parser.pos, false);
                    }
                    o = true;
                    parser.inc(1);
                    c = parser.next();
                }
                b'.' => {
                    first = false;
                    if decimal {
                        break (parser.pos, false);
                    }
                    decimal = true;
                    parser.inc(1);
                    c = parser.next();
                }
                b'+' => {
                    first = false;
                    if x {
                        break (parser.pos, false);
                    }
                    parser.inc(1);
                    c = parser.next();
                }
                b'-' => {
                    first = false;
                    if minus {
                        break (parser.pos, false);
                    }
                    minus = true;
                    parser.inc(1);
                    c = parser.next();
                }
                _ => break (parser.pos, false),
            }
        };

        self.append_unknown_source_slice(parser, start, end);

        if !valid {
            return;
        }

        let lexed = &parser.input[start..end];
        let mut scalar = if x || o || hex {
            match parse_unsigned_radix0(lexed) {
                Some(v) => NodeScalar::Number(v as f64),
                None => return,
            }
        } else {
            // [10.2.1.4] Core schema float/int regex. The lexer loop above is
            // permissive, so validate the consumed slice before parsing.
            if !is_core_schema_number(lexed, first_char) {
                return;
            }
            match parse_double(lexed) {
                Some(v) => NodeScalar::Number(v),
                None => return,
            }
        };

        self.resolved = true;

        if matches!(self.tag, NodeTag::None | NodeTag::Float | NodeTag::Int) {
            self.resolved_scalar_len = self.str_builder.len();
            if first_char == FirstChar::Negative {
                if let NodeScalar::Number(n) = &mut scalar {
                    *n = -*n;
                }
            }
            self.scalar = Some(scalar);
        }
    }
}

/// [10.2.1.4] Core schema int/float pattern:
///   `[-+]? ( \. [0-9]+ | [0-9]+ ( \. [0-9]* )? ) ( [eE] [-+]? [0-9]+ )?`
/// (a leading `.` or sign may already be consumed: `first_char`).
fn is_core_schema_number(s: &[u8], first_char: FirstChar) -> bool {
    let len = s.len();
    let mut i = 0;
    let digit = |j: usize| j < len && s[j].is_ascii_digit();
    let saw_leading_dot = first_char == FirstChar::Dot || (i < len && s[i] == b'.' && {
        i += 1;
        true
    });
    if !digit(i) {
        return false;
    }
    while digit(i) {
        i += 1;
    }
    if !saw_leading_dot && i < len && s[i] == b'.' {
        i += 1;
        while digit(i) {
            i += 1;
        }
    }
    if i < len && matches!(s[i], b'e' | b'E') {
        i += 1;
        if i < len && matches!(s[i], b'+' | b'-') {
            i += 1;
        }
        if !digit(i) {
            return false;
        }
        while digit(i) {
            i += 1;
        }
    }
    i == len
}

/// `WTF::parseDouble` of a slice the schema check has passed: a decimal
/// number, rounded correctly (an overflow is Infinity).
fn parse_double(s: &[u8]) -> Option<f64> {
    let t = std::str::from_utf8(s).ok()?;
    // Rust's parser wants a digit before the exponent and takes `1.` and `.5`.
    let t = t.replace(".e", ".0e").replace(".E", ".0E");
    t.parse::<f64>().ok()
}

/// bun_core::fmt::parse_unsigned::<u64>(s, 0): `0x`/`0o`/`0b` pick the radix,
/// else decimal; `_` separates digits; past u64 is an error.
fn parse_unsigned_radix0(s: &[u8]) -> Option<u64> {
    let (digits, radix) = match s {
        [b'0', b'x' | b'X', rest @ ..] => (rest, 16),
        [b'0', b'o' | b'O', rest @ ..] => (rest, 8),
        [b'0', b'b' | b'B', rest @ ..] => (rest, 2),
        _ => (s, 10),
    };
    if digits.is_empty() || digits[0] == b'_' || digits[digits.len() - 1] == b'_' {
        return None;
    }
    let mut acc: u128 = 0;
    for &c in digits {
        if c == b'_' {
            continue;
        }
        let d = match c {
            b'0'..=b'9' => c - b'0',
            b'a'..=b'z' => c - b'a' + 10,
            b'A'..=b'Z' => c - b'A' + 10,
            _ => return None,
        } as u128;
        if d >= radix {
            return None;
        }
        acc = acc.checked_mul(radix)?.checked_add(d)?;
    }
    u64::try_from(acc).ok()
}

// ──────────────────────────────── tags and scalars ────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq)]
enum NodeTag {
    /// ''
    None,
    /// '!'
    NonSpecific,
    /// '!!bool'
    Bool,
    /// '!!int'
    Int,
    /// '!!float'
    Float,
    /// '!!null'
    Null,
    /// '!!str'
    Str,
    /// '!<...>'
    Verbatim,
    /// '!!unknown'
    Unknown,
}

#[derive(Clone, Debug)]
enum NodeScalar {
    Null,
    Boolean(bool),
    Number(f64),
    String(YamlString),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ScalarStyle {
    Plain { multiline: bool },
    Block,
    Quoted,
}

#[derive(Clone, Debug)]
struct TokenScalar {
    data: NodeScalar,
    style: ScalarStyle,
}

#[derive(Clone, Debug)]
enum TokenData {
    Eof,
    /// `-`
    SequenceEntry,
    /// `?`
    MappingKey,
    /// `:`
    MappingValue,
    /// `,`
    CollectEntry,
    /// `[`
    SequenceStart,
    /// `]`
    SequenceEnd,
    /// `{`
    MappingStart,
    /// `}`
    MappingEnd,
    /// `&`
    Anchor(StringRange),
    /// `*`
    Alias(StringRange),
    /// `!`
    Tag(NodeTag),
    /// `%`
    Directive,
    /// `@` or `` ` ``
    Reserved,
    /// `---`
    DocumentStart,
    /// `...`
    DocumentEnd,
    Scalar(TokenScalar),
}

#[derive(Clone, Debug)]
struct Token {
    start: Pos,
    indent: Indent,
    line: Line,
    data: TokenData,
}

impl Token {
    fn tag(&self) -> NodeTag {
        match self.data {
            TokenData::Tag(t) => t,
            _ => NodeTag::None,
        }
    }
}

enum Directive {
    Yaml,
    Other,
}

// ──────────────────────────────── anchors and props ────────────────────────────────

/// A scanned `&name` not yet bound to the node it annotates.
struct PendingAnchor {
    name: StringRange,
    line: Line,
}

#[derive(Clone, Copy)]
struct OpenCollection {
    anchor: StringRange,
    node: Expr,
}

#[derive(Default)]
struct NodeProperties {
    has_anchor: Option<PendingAnchor>,
    has_tag: Option<Token>,
    // when properties for mapping and first key are right next to eachother
    has_mapping_anchor: Option<PendingAnchor>,
    has_mapping_tag: Option<Token>,
}

struct ImplicitKeyAnchors {
    key_anchor: Option<PendingAnchor>,
    mapping_anchor: Option<PendingAnchor>,
}

impl NodeProperties {
    fn has_anchor_or_tag(&self) -> bool {
        self.has_anchor.is_some() || self.has_tag.is_some()
    }

    fn set_anchor(&mut self, anchor: PendingAnchor) -> Result<(), ParseError> {
        if let Some(previous) = self.has_anchor.take() {
            if previous.line == anchor.line || self.has_mapping_anchor.is_some() {
                return Err(ParseError::MultipleAnchors);
            }
            self.has_mapping_anchor = Some(previous);
        }
        self.has_anchor = Some(anchor);
        Ok(())
    }

    fn anchor_line(&self) -> Option<Line> {
        self.has_anchor.as_ref().map(|a| a.line)
    }

    /// The anchor annotating a flow collection that starts on `line`.
    fn take_flow_node_anchor(&mut self, line: Line) -> Option<PendingAnchor> {
        if self.has_anchor.as_ref().is_some_and(|a| a.line == line) {
            self.has_anchor.take()
        } else {
            None
        }
    }

    fn take_block_mapping_anchor(&mut self, implicit_key_line: Line) -> Result<Option<PendingAnchor>, ParseError> {
        let anchors = self.take_implicit_key_anchors(implicit_key_line)?;
        debug_assert!(anchors.key_anchor.is_none());
        Ok(anchors.mapping_anchor)
    }

    /// Splits the pending anchors between an implicit key on
    /// `implicit_key_line` and the block mapping it starts.
    fn take_implicit_key_anchors(&mut self, implicit_key_line: Line) -> Result<ImplicitKeyAnchors, ParseError> {
        if let Some(mapping_anchor) = self.has_mapping_anchor.take() {
            let inner = self.has_anchor.take();
            if inner.as_ref().is_some_and(|a| a.line != implicit_key_line) {
                return Err(ParseError::MultipleAnchors);
            }
            return Ok(ImplicitKeyAnchors { key_anchor: inner, mapping_anchor: Some(mapping_anchor) });
        }
        if let Some(mystery_anchor) = self.has_anchor.take() {
            // might be the anchor for the key, or anchor for the mapping
            if mystery_anchor.line == implicit_key_line {
                return Ok(ImplicitKeyAnchors { key_anchor: Some(mystery_anchor), mapping_anchor: None });
            }
            return Ok(ImplicitKeyAnchors { key_anchor: None, mapping_anchor: Some(mystery_anchor) });
        }
        Ok(ImplicitKeyAnchors { key_anchor: None, mapping_anchor: None })
    }

    fn set_tag(&mut self, tag_token: Token) -> Result<(), ParseError> {
        if let Some(previous) = &self.has_tag {
            if previous.line == tag_token.line {
                return Err(ParseError::MultipleTags);
            }
            self.has_mapping_tag = Some(previous.clone());
        }
        self.has_tag = Some(tag_token);
        Ok(())
    }

    fn tag(&self) -> NodeTag {
        self.has_tag.as_ref().map_or(NodeTag::None, Token::tag)
    }

    fn tag_line(&self) -> Option<Line> {
        self.has_tag.as_ref().map(|t| t.line)
    }

    fn take_tag(&mut self) -> NodeTag {
        let t = self.tag();
        self.has_tag = None;
        t
    }
}

#[derive(Default)]
struct ParseNodeOptions {
    current_mapping_indent: Option<Indent>,
    explicit_mapping_key: bool,
    /// [139] ns-flow-seq-entry may be a [150] ns-flow-pair.
    flow_pair_allowed: bool,
    scanned_tag: Option<Token>,
    scanned_anchor: Option<PendingAnchor>,
}

#[derive(Clone, Copy)]
struct ScanOptions {
    /// Used by compact sequences. We need to add the parent indentation
    additional_parent_indent: Option<Indent>,
    /// If a scalar is scanned, this tag might be used.
    tag: NodeTag,
    /// The scanner only counts indentation after a newline (or in compact
    /// collections). First scan needs to count indentation.
    first_scan: bool,
    outside_context: bool,
}

impl Default for ScanOptions {
    fn default() -> Self {
        ScanOptions { additional_parent_indent: None, tag: NodeTag::None, first_scan: false, outside_context: false }
    }
}

fn tagged(tag: NodeTag) -> ScanOptions {
    ScanOptions { tag, ..Default::default() }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Escape {
    X = 2,
    LowerU = 4,
    UpperU = 8,
}

/// Spec-level kind of the [185] s-l+block-indented call site.
#[derive(Clone, Copy, PartialEq, Eq)]
enum BlockIndentedKind {
    /// [186] `c-l-block-seq-entry`: c = BLOCK-IN.
    SeqEntry,
    /// [190] `c-l-block-map-explicit-key`: c = BLOCK-OUT.
    MapExplicitKey,
    /// [191]/[194] block-map value: c = BLOCK-OUT.
    MapValue { flow_pair_allowed: bool },
}

// ──────────────────────────────── merge keys ────────────────────────────────

struct MappingProps {
    list: Vec<Prop>,
    merge_index: HashMap<u64, Vec<usize>>,
    merge_indexed: usize,
}

const MAX_MERGED_PROPERTIES: usize = 1024 * 1024;
/// Nodes that may be reached through alias expansion in one document.
const MAX_ALIAS_EXPANSION: usize = 16 * 1024 * 1024;

/// Merge keys compare scalars by value and collections by identity.
fn merge_key_eql(nodes: &[Node], l: Expr, r: Expr) -> bool {
    match (&nodes[l.0], &nodes[r.0]) {
        (Node::Null, Node::Null) => true,
        (Node::Bool(a), Node::Bool(b)) => a == b,
        (Node::Num(a), Node::Num(b)) => a == b,
        (Node::Str(a), Node::Str(b)) => a == b,
        (Node::Arr(_), Node::Arr(_)) | (Node::Obj(_), Node::Obj(_)) => l == r,
        _ => false,
    }
}

fn merge_key_hash(nodes: &[Node], key: Expr) -> u64 {
    use std::hash::{Hash, Hasher};
    match &nodes[key.0] {
        Node::Null => 0,
        Node::Bool(b) => 1 + u64::from(*b),
        Node::Num(n) => (if *n == 0.0 { 0.0 } else { *n }).to_bits(),
        Node::Str(s) => {
            let mut h = std::collections::hash_map::DefaultHasher::new();
            s.hash(&mut h);
            h.finish()
        }
        Node::Arr(_) | Node::Obj(_) => key.0 as u64,
    }
}

impl MappingProps {
    fn new() -> Self {
        MappingProps { list: Vec::new(), merge_index: HashMap::new(), merge_indexed: 0 }
    }

    fn append(&mut self, key: Expr, value: Expr) {
        self.list.push(Prop { key, value });
    }

    fn merge(&mut self, nodes: &[Node], merge_props: &[Prop], budget: &mut usize) -> Result<(), ParseError> {
        while self.merge_indexed < self.list.len() {
            let idx = self.merge_indexed;
            let hash = merge_key_hash(nodes, self.list[idx].key);
            self.merge_index.entry(hash).or_default().push(idx);
            self.merge_indexed += 1;
        }
        'next: for merge_prop in merge_props.iter().rev() {
            let hash = merge_key_hash(nodes, merge_prop.key);
            if let Some(candidates) = self.merge_index.get(&hash) {
                if candidates.iter().any(|&i| merge_key_eql(nodes, self.list[i].key, merge_prop.key)) {
                    continue 'next;
                }
            }
            *budget = budget.checked_sub(1).ok_or(ParseError::OutOfMemory)?;
            self.list.push(*merge_prop);
            self.merge_index.entry(hash).or_default().push(self.list.len() - 1);
            self.merge_indexed = self.list.len();
        }
        Ok(())
    }
}

// ─────────────────────────────────── the parser ───────────────────────────────────

struct Parser<'i> {
    input: &'i [u8],
    pos: Pos,
    /// Position of the first byte of the current line.
    line_start_pos: Pos,
    line_indent: Indent,
    /// A tab was seen between the line's s-indent and the current token's content.
    tab_after_indent: bool,
    line: Line,
    token: Token,

    context: ContextStack,
    block_indents: Vec<Indent>,

    explicit_document_start_line: Option<Line>,

    anchors: HashMap<Vec<u8>, Expr>,
    /// Anchored collections enclosing the current position, innermost last.
    open_collections: Vec<OpenCollection>,
    /// An alias in this document resolved to an enclosing collection.
    has_cyclic_alias: bool,
    tag_handles: HashSet<Vec<u8>>,

    depth: usize,
    merge_props_budget: usize,
    alias_expansion_budget: usize,

    nodes: Vec<Node>,
}

impl<'i> Parser<'i> {
    fn init(input: &'i [u8]) -> Self {
        // [206] l-document-prefix ::= c-byte-order-mark? l-comment*
        let start = if input.starts_with(&[0xEF, 0xBB, 0xBF]) { 3 } else { 0 };
        Parser {
            input,
            pos: start,
            line_start_pos: start,
            line_indent: 0,
            tab_after_indent: false,
            line: 1,
            token: Token { start: 0, indent: 0, line: 1, data: TokenData::Eof },
            context: ContextStack { list: Vec::new() },
            block_indents: Vec::new(),
            explicit_document_start_line: None,
            anchors: HashMap::new(),
            open_collections: Vec::new(),
            has_cyclic_alias: false,
            tag_handles: HashSet::new(),
            depth: 0,
            merge_props_budget: MAX_MERGED_PROPERTIES,
            alias_expansion_budget: MAX_ALIAS_EXPANSION,
            nodes: Vec::new(),
        }
    }

    fn node(&mut self, n: Node) -> Expr {
        self.nodes.push(n);
        Expr(self.nodes.len() - 1)
    }

    fn null(&mut self) -> Expr {
        self.node(Node::Null)
    }

    fn resolve_null(&mut self, tag: NodeTag) -> Expr {
        match tag {
            // non-specific tags become seq, map, or str
            NodeTag::NonSpecific | NodeTag::Str => self.node(Node::Str(Vec::new())),
            _ => self.null(),
        }
    }

    fn scalar_to_expr(&mut self, scalar: NodeScalar) -> Expr {
        let node = match scalar {
            NodeScalar::Null => Node::Null,
            NodeScalar::Boolean(b) => Node::Bool(b),
            NodeScalar::Number(n) => Node::Num(n),
            NodeScalar::String(YamlString::Range(r)) => Node::Str(r.slice(self.input).to_vec()),
            NodeScalar::String(YamlString::List(l)) => Node::Str(l),
        };
        self.node(node)
    }

    fn parse(&mut self) -> Result<Vec<Expr>, ParseError> {
        self.scan(ScanOptions { first_scan: true, ..Default::default() })?;
        self.parse_stream()
    }

    fn parse_stream(&mut self) -> Result<Vec<Expr>, ParseError> {
        let mut docs = Vec::new();
        // we want one null document if eof, not zero documents.
        let mut first = true;
        while first || !matches!(self.token.data, TokenData::Eof) {
            first = false;
            docs.push(self.parse_document()?);
        }
        Ok(docs)
    }

    fn peek(&self, n: usize) -> u8 {
        self.input.get(self.pos + n).copied().unwrap_or(0)
    }

    fn inc(&mut self, n: usize) {
        self.pos = (self.pos + n).min(self.input.len());
    }

    fn newline(&mut self) {
        self.line_indent = 0;
        self.tab_after_indent = false;
        self.line_start_pos = self.pos + 1;
        self.line += 1;
    }

    fn token_at(&self, start: Pos, data: TokenData) -> Token {
        Token { start, indent: self.line_indent, line: self.line, data }
    }

    fn remain(&self) -> &'i [u8] {
        &self.input[self.pos..]
    }

    fn remain_starts_with(&self, cs: &[u8]) -> bool {
        self.remain().starts_with(cs)
    }

    fn next(&self) -> u8 {
        self.input.get(self.pos).copied().unwrap_or(0)
    }

    // ── parseDirective ──

    fn parse_directive(&mut self) -> Result<Directive, ParseError> {
        if self.token.indent != 0 {
            return Err(ParseError::InvalidDirective);
        }

        // yaml directive
        if self.remain_starts_with(b"YAML") && self.is_s_white_at(4) {
            self.inc(4);
            self.try_skip_s_white()?;
            self.try_skip_ns_dec_digits()?;
            self.try_skip_char(b'.')?;
            self.try_skip_ns_dec_digits()?;
            // s-l-comments
            self.try_skip_to_new_line()?;
            return Ok(Directive::Yaml);
        }

        // tag directive
        if self.remain_starts_with(b"TAG") && self.is_s_white_at(3) {
            self.inc(3);
            self.try_skip_s_white()?;
            self.try_skip_char(b'!')?;

            // primary tag handle
            if self.is_s_white() {
                self.skip_s_white();
                self.parse_directive_tag_prefix()?;
                self.try_skip_to_new_line()?;
                return Ok(Directive::Other);
            }

            // secondary tag handle
            if self.is_char(b'!') {
                self.inc(1);
                self.try_skip_s_white()?;
                self.parse_directive_tag_prefix()?;
                self.try_skip_to_new_line()?;
                return Ok(Directive::Other);
            }

            // named tag handle
            let off = self.pos;
            self.try_skip_ns_word_chars()?;
            let handle = StringRange { off, end: self.pos };
            self.try_skip_char(b'!')?;
            self.try_skip_s_white()?;
            self.tag_handles.insert(handle.slice(self.input).to_vec());
            self.parse_directive_tag_prefix()?;
            self.try_skip_to_new_line()?;
            return Ok(Directive::Other);
        }

        // reserved directive
        self.try_skip_ns_chars()?;
        self.skip_s_white();
        while self.is_ns_char() {
            self.skip_ns_chars();
            self.skip_s_white();
        }
        self.try_skip_to_new_line()?;
        Ok(Directive::Other)
    }

    fn parse_directive_tag_prefix(&mut self) -> Result<(), ParseError> {
        // local tag prefix
        if self.is_char(b'!') {
            self.inc(1);
            self.skip_ns_uri_chars();
            return Ok(());
        }
        // global tag prefix
        if let Some(len) = self.is_ns_tag_char() {
            self.inc(len);
            self.skip_ns_uri_chars();
            return Ok(());
        }
        Err(ParseError::InvalidDirective)
    }

    fn parse_document(&mut self) -> Result<Expr, ParseError> {
        self.anchors.clear();
        self.has_cyclic_alias = false;
        self.tag_handles.clear();

        let mut has_directives = false;
        let mut has_yaml_directive = false;

        while matches!(self.token.data, TokenData::Directive) {
            if let Directive::Yaml = self.parse_directive()? {
                if has_yaml_directive {
                    return Err(ParseError::MultipleYamlDirectives);
                }
                has_yaml_directive = true;
            }
            has_directives = true;
            self.scan(ScanOptions::default())?;
        }

        self.explicit_document_start_line = None;

        if matches!(self.token.data, TokenData::DocumentStart) {
            self.explicit_document_start_line = Some(self.token.line);
            self.scan(ScanOptions::default())?;
        } else if has_directives {
            // if there's directives they must end with '---'
            return Err(ParseError::UnexpectedToken);
        }

        let root = self.parse_node(ParseNodeOptions::default())?;

        // If document_start it needs to create a new document. If
        // document_end, consume as many as possible. They should not create
        // new documents.
        match self.token.data {
            TokenData::Eof | TokenData::DocumentStart => {}
            TokenData::DocumentEnd => {
                let mut document_end_line = self.token.line;
                self.scan(ScanOptions::default())?;
                // consume all bare documents
                while matches!(self.token.data, TokenData::DocumentEnd) {
                    document_end_line = self.token.line;
                    self.scan(ScanOptions::default())?;
                }
                if self.token.line == document_end_line && !matches!(self.token.data, TokenData::Eof) {
                    return Err(ParseError::UnexpectedToken);
                }
            }
            _ => return Err(ParseError::UnexpectedToken),
        }

        Ok(root)
    }

    /// [149] a JSON-style key in flow context is scanned in flow-key.
    fn maybe_set_json_key(&mut self, allowed: bool) -> bool {
        if allowed && self.context.get() == Context::FlowIn {
            self.context.set(Context::FlowKey);
            return true;
        }
        false
    }

    fn unset_json_key(&mut self, was_set: bool) {
        if was_set {
            self.context.unset(Context::FlowKey);
        }
    }

    /// `scan` with FlowKey pushed around it.
    fn scan_flow_key(&mut self) -> Result<(), ParseError> {
        self.context.set(Context::FlowKey);
        let r = self.scan(ScanOptions::default());
        self.context.unset(Context::FlowKey);
        r
    }

    /// [142]/[143] Consume the `?` and parse the flow explicit-entry key.
    fn parse_flow_explicit_key(&mut self) -> Result<Expr, ParseError> {
        debug_assert!(matches!(self.token.data, TokenData::MappingKey));

        self.scan(ScanOptions::default())?;

        if matches!(self.token.data, TokenData::MappingValue | TokenData::CollectEntry | TokenData::MappingEnd | TokenData::SequenceEnd) {
            return Ok(self.null());
        }

        // [143] neither admits another `?`.
        if matches!(self.token.data, TokenData::MappingKey) {
            return Err(ParseError::UnexpectedToken);
        }

        let mut scanned_tag: Option<Token> = None;
        let mut scanned_anchor: Option<PendingAnchor> = None;
        loop {
            match self.token.data {
                TokenData::Anchor(name) if scanned_anchor.is_none() => {
                    scanned_anchor = Some(PendingAnchor { name, line: self.token.line });
                }
                TokenData::Tag(_) if scanned_tag.is_none() => {
                    scanned_tag = Some(self.token.clone());
                }
                _ => break,
            }
            let tag = scanned_tag.as_ref().map_or(NodeTag::None, Token::tag);
            self.scan(tagged(tag))?;
            if matches!(self.token.data, TokenData::MappingValue | TokenData::CollectEntry | TokenData::MappingEnd | TokenData::SequenceEnd) {
                return Ok(self.props_to_e_node(&scanned_tag, scanned_anchor));
            }
        }

        self.context.set(Context::FlowKey);
        let k = self.parse_node(ParseNodeOptions { explicit_mapping_key: true, scanned_tag, scanned_anchor, ..Default::default() });
        self.context.unset(Context::FlowKey);
        k
    }

    fn parse_flow_sequence(&mut self, anchor: Option<PendingAnchor>) -> Result<Expr, ParseError> {
        self.parse_collection(anchor, false, |p| p.parse_flow_sequence_entries().map(Coll::Arr))
    }

    fn parse_flow_sequence_entries(&mut self) -> Result<Vec<Expr>, ParseError> {
        let mut seq = Vec::new();
        self.context.set(Context::FlowIn);
        let result = self.flow_sequence_body(&mut seq);
        self.context.unset(Context::FlowIn);
        result?;
        self.scan(ScanOptions::default())?;
        Ok(seq)
    }

    fn flow_sequence_body(&mut self, seq: &mut Vec<Expr>) -> Result<(), ParseError> {
        self.scan(ScanOptions::default())?;
        while !matches!(self.token.data, TokenData::SequenceEnd) {
            let item = if matches!(self.token.data, TokenData::MappingKey) {
                // [150] ns-flow-pair ::= '?' s-separate ns-flow-map-explicit-entry
                let key = self.parse_flow_explicit_key()?;
                let value = if matches!(self.token.data, TokenData::MappingValue) {
                    self.scan(ScanOptions::default())?;
                    if matches!(self.token.data, TokenData::CollectEntry | TokenData::SequenceEnd) {
                        self.null()
                    } else {
                        let indent = self.token.indent;
                        self.parse_node(ParseNodeOptions { current_mapping_indent: Some(indent), ..Default::default() })?
                    }
                } else {
                    self.null()
                };
                let mut props = MappingProps::new();
                self.append_entry(&mut props, key, value)?;
                self.node(Node::Obj(props.list))
            } else {
                self.parse_node(ParseNodeOptions { flow_pair_allowed: true, ..Default::default() })?
            };
            seq.push(item);

            if matches!(self.token.data, TokenData::SequenceEnd) {
                break;
            }
            if !matches!(self.token.data, TokenData::CollectEntry) {
                return Err(ParseError::UnexpectedToken);
            }
            self.scan(ScanOptions::default())?;
        }
        Ok(())
    }

    fn parse_flow_mapping(&mut self, anchor: Option<PendingAnchor>) -> Result<Expr, ParseError> {
        self.parse_collection(anchor, true, |p| p.parse_flow_mapping_entries().map(Coll::Obj))
    }

    fn parse_flow_mapping_entries(&mut self) -> Result<Vec<Prop>, ParseError> {
        let mut props = MappingProps::new();
        self.context.set(Context::FlowIn);
        let result = self.flow_mapping_body(&mut props);
        self.context.unset(Context::FlowIn);
        result?;
        self.scan(ScanOptions::default())?;
        Ok(props.list)
    }

    fn flow_mapping_body(&mut self, props: &mut MappingProps) -> Result<(), ParseError> {
        self.scan_flow_key()?;

        while !matches!(self.token.data, TokenData::MappingEnd) {
            // [142] `? …` and bare `:` are handled here.
            let key = if matches!(self.token.data, TokenData::MappingKey) {
                self.parse_flow_explicit_key()?
            } else if matches!(self.token.data, TokenData::MappingValue) {
                // [147] e-node key followed by `:`
                self.null()
            } else {
                self.context.set(Context::FlowKey);
                let k = self.parse_node(ParseNodeOptions::default());
                self.context.unset(Context::FlowKey);
                k?
            };

            match self.token.data {
                TokenData::CollectEntry => {
                    let value = self.null();
                    props.append(key, value);
                    self.scan_flow_key()?;
                    continue;
                }
                TokenData::MappingEnd => {
                    let value = self.null();
                    props.append(key, value);
                    continue;
                }
                TokenData::MappingValue => {}
                _ => return Err(ParseError::UnexpectedToken),
            }

            self.scan(ScanOptions::default())?;

            if matches!(self.token.data, TokenData::MappingEnd | TokenData::CollectEntry) {
                let value = self.null();
                props.append(key, value);
            } else {
                // [147] the value is ns-flow-node (`{a: b: c}` is not a pair).
                let indent = self.token.indent;
                let value = self.parse_node(ParseNodeOptions { current_mapping_indent: Some(indent), ..Default::default() })?;
                self.append_entry(props, key, value)?;
            }

            // [140] ns-s-flow-map-entries: after an entry, only `,` or `}`.
            match self.token.data {
                TokenData::CollectEntry => self.scan_flow_key()?,
                TokenData::MappingEnd => {}
                _ => return Err(ParseError::UnexpectedToken),
            }
        }
        Ok(())
    }

    fn parse_block_sequence(&mut self, anchor: Option<PendingAnchor>) -> Result<Expr, ParseError> {
        self.parse_collection(anchor, false, |p| p.parse_block_sequence_entries().map(Coll::Arr))
    }

    fn parse_block_sequence_entries(&mut self) -> Result<Vec<Expr>, ParseError> {
        let sequence_indent = self.token.indent;

        // [200] same-line content after `---` can only be a flow node.
        if self.explicit_document_start_line == Some(self.token.line) {
            return Err(ParseError::UnexpectedToken);
        }

        self.block_indents.push(sequence_indent);
        let result = self.block_sequence_body(sequence_indent);
        self.block_indents.pop();
        result
    }

    fn block_sequence_body(&mut self, sequence_indent: Indent) -> Result<Vec<Expr>, ParseError> {
        let mut seq = Vec::new();
        let mut prev_line: Line = 0;

        while matches!(self.token.data, TokenData::SequenceEntry) && self.token.indent == sequence_indent {
            // [184] each `-` sits at s-indent(n) (spaces only).
            if self.tab_after_indent {
                return Err(ParseError::TabIndentation);
            }
            let entry_line = self.token.line;
            let entry_start = self.token.start;

            if !seq.is_empty() && prev_line == entry_line {
                // only the first entry can be another sequence entry on the same line
                break;
            }
            prev_line = entry_line;

            self.scan(ScanOptions { additional_parent_indent: Some(sequence_indent + 1), ..Default::default() })?;

            let item = self.parse_block_indented(sequence_indent, entry_line, entry_start + 2, BlockIndentedKind::SeqEntry)?;
            seq.push(item);
        }
        Ok(seq)
    }

    /// [190] c-l-block-map-explicit-key. The current token is the `?`.
    fn parse_block_explicit_key(&mut self, mapping_start: Pos, mapping_indent: Indent, mapping_line: Line) -> Result<Expr, ParseError> {
        self.block_indents.push(mapping_indent);
        let key = (|| {
            self.scan(ScanOptions { additional_parent_indent: Some(mapping_indent + 1), ..Default::default() })?;
            self.parse_block_indented(mapping_indent, mapping_line, mapping_start, BlockIndentedKind::MapExplicitKey)
        })();
        self.block_indents.pop();
        key
    }

    fn parse_block_mapping(&mut self, anchor: Option<PendingAnchor>, first_key: Expr, mapping_indent: Indent, mapping_line: Line, flow_pair_allowed: bool) -> Result<Expr, ParseError> {
        self.parse_collection(anchor, true, |p| p.parse_block_mapping_entries(first_key, mapping_indent, mapping_line, flow_pair_allowed).map(Coll::Obj))
    }

    /// The current token is the one after `first_key`.
    fn parse_block_mapping_entries(&mut self, first_key: Expr, mapping_indent: Indent, mapping_line: Line, flow_pair_allowed: bool) -> Result<Vec<Prop>, ParseError> {
        if self.explicit_document_start_line == Some(mapping_line) {
            return Err(ParseError::UnexpectedToken);
        }

        // Reached from a flow collection (`["a": b]`), the key's column is not
        // a block boundary.
        let pushed_block_indent = !matches!(self.context.get(), Context::FlowIn | Context::FlowKey);
        if pushed_block_indent {
            self.block_indents.push(mapping_indent);
        }
        let result = self.block_mapping_body(first_key, mapping_indent, mapping_line, flow_pair_allowed);
        if pushed_block_indent {
            self.block_indents.pop();
        }
        result
    }

    fn block_mapping_body(&mut self, first_key: Expr, mapping_indent: Indent, mapping_line: Line, flow_pair_allowed: bool) -> Result<Vec<Prop>, ParseError> {
        let mut props = MappingProps::new();
        let mut first_entry_end_line = mapping_line;

        {
            // get the first value
            let mapping_value_start = self.token.start;
            let mapping_value_line = self.token.line;

            let value = match self.token.data {
                // it's a !!set entry
                TokenData::MappingKey => {
                    if self.token.line == mapping_line {
                        return Err(ParseError::UnexpectedToken);
                    }
                    self.null()
                }
                TokenData::MappingValue => 'value: {
                    first_entry_end_line = mapping_value_line;
                    // [191] the `:` must be at exactly the `?` indent (block ctx).
                    if mapping_value_line != mapping_line
                        && !matches!(self.context.get(), Context::FlowIn | Context::FlowKey)
                        && (self.token.indent != mapping_indent || self.tab_after_indent)
                    {
                        if self.token.indent < mapping_indent {
                            // [189] e-node — `:` belongs to an outer construct.
                            break 'value self.null();
                        }
                        return Err(if self.tab_after_indent { ParseError::TabIndentation } else { ParseError::UnexpectedToken });
                    }
                    let parent_indent = (mapping_value_line != mapping_line).then_some(mapping_indent + 1);
                    self.scan(ScanOptions { additional_parent_indent: parent_indent, ..Default::default() })?;
                    self.parse_block_indented(mapping_indent, mapping_value_line, mapping_value_start, BlockIndentedKind::MapValue { flow_pair_allowed })?
                }
                // [189] explicit-value is optional.
                _ => self.null(),
            };

            self.append_entry(&mut props, first_key, value)?;
        }

        if self.context.get() == Context::FlowIn {
            return Ok(props.list);
        }

        self.context.set(Context::BlockIn);
        let inner = self.block_mapping_rest(&mut props, mapping_indent, first_entry_end_line);
        self.context.unset(Context::BlockIn);
        inner?;

        Ok(props.list)
    }

    fn block_mapping_rest(&mut self, props: &mut MappingProps, mapping_indent: Indent, first_entry_end_line: Line) -> Result<(), ParseError> {
        let mut previous_line = first_entry_end_line;

        while !matches!(self.token.data, TokenData::Eof | TokenData::DocumentStart | TokenData::DocumentEnd)
            && self.token.indent == mapping_indent
            && self.token.line != previous_line
        {
            // [192]/[195] each entry sits at s-indent(n) (spaces only).
            if self.tab_after_indent {
                return Err(ParseError::TabIndentation);
            }
            let key_line = self.token.line;
            previous_line = key_line;
            let explicit_key = matches!(self.token.data, TokenData::MappingKey);

            let key = self.parse_node(ParseNodeOptions { current_mapping_indent: Some(mapping_indent), ..Default::default() })?;

            match self.token.data {
                TokenData::Eof => {
                    if explicit_key {
                        let value = self.null();
                        props.append(key, value);
                        continue;
                    }
                    return Err(ParseError::UnexpectedToken);
                }
                TokenData::MappingValue if explicit_key => {
                    // [191] l-block-map-explicit-value ::= s-indent(n) ':' …
                    if self.token.indent != mapping_indent || self.tab_after_indent {
                        if self.token.indent < mapping_indent {
                            let value = self.null();
                            props.append(key, value);
                            continue;
                        }
                        return Err(if self.tab_after_indent { ParseError::TabIndentation } else { ParseError::UnexpectedToken });
                    }
                }
                TokenData::MappingValue => {
                    if key_line != self.token.line {
                        return Err(ParseError::MultilineImplicitKey);
                    }
                }
                TokenData::MappingKey => {}
                _ => {
                    if explicit_key {
                        let value = self.null();
                        props.append(key, value);
                        continue;
                    }
                    return Err(ParseError::UnexpectedToken);
                }
            }

            let mapping_value_line = self.token.line;
            let mapping_value_start = self.token.start;
            if matches!(self.token.data, TokenData::MappingValue) {
                previous_line = mapping_value_line;
            }

            let value = match self.token.data {
                // it's a !!set entry
                TokenData::MappingKey => {
                    if self.token.line == key_line {
                        return Err(ParseError::UnexpectedToken);
                    }
                    self.null()
                }
                _ => {
                    let parent_indent = (mapping_value_line != key_line).then_some(mapping_indent + 1);
                    self.scan(ScanOptions { additional_parent_indent: parent_indent, ..Default::default() })?;
                    self.parse_block_indented(mapping_indent, mapping_value_line, mapping_value_start, BlockIndentedKind::MapValue { flow_pair_allowed: false })?
                }
            };

            self.append_entry(props, key, value)?;
        }
        Ok(())
    }

    /// Appends `key: value` to `props`, expanding a `<<` merge key.
    fn append_entry(&mut self, props: &mut MappingProps, key: Expr, value: Expr) -> Result<(), ParseError> {
        let is_merge_key = matches!(&self.nodes[key.0], Node::Str(s) if s == b"<<");
        if is_merge_key {
            self.reject_open_merge_source(value)?;
            match self.nodes[value.0].clone() {
                Node::Obj(source) => {
                    props.merge(&self.nodes, &source, &mut self.merge_props_budget)?;
                    return Ok(());
                }
                Node::Arr(items) => {
                    for item in items {
                        if let Node::Obj(source) = self.nodes[item.0].clone() {
                            self.reject_open_merge_source(item)?;
                            props.merge(&self.nodes, &source, &mut self.merge_props_budget)?;
                        }
                    }
                    return Ok(());
                }
                _ => {}
            }
        }
        props.append(key, value);
        Ok(())
    }

    fn reject_open_merge_source(&mut self, node: Expr) -> Result<(), ParseError> {
        // An open collection is only reachable through a cyclic alias.
        if !self.has_cyclic_alias || !self.is_open_collection(node) {
            return Ok(());
        }
        Err(ParseError::CyclicMerge)
    }

    // ── anchors ──

    fn bind_anchor(&mut self, anchor: PendingAnchor, node: Expr) {
        self.anchors.insert(anchor.name.slice(self.input).to_vec(), node);
    }

    /// Parses a collection node: allocated empty before `body` parses its
    /// entries, so a cyclic alias inside it points at the node returned.
    fn parse_collection(&mut self, anchor: Option<PendingAnchor>, object: bool, body: impl FnOnce(&mut Self) -> Result<Coll, ParseError>) -> Result<Expr, ParseError> {
        let node = self.node(if object { Node::Obj(Vec::new()) } else { Node::Arr(Vec::new()) });
        let Some(anchor) = anchor else {
            let filled = body(self)?;
            self.fill(node, filled);
            return Ok(node);
        };
        self.open_collections.push(OpenCollection { anchor: anchor.name, node });
        let result = body(self);
        self.open_collections.pop();
        let filled = result?;
        self.fill(node, filled);
        self.bind_anchor(anchor, node);
        Ok(node)
    }

    fn fill(&mut self, node: Expr, filled: Coll) {
        self.nodes[node.0] = match filled {
            Coll::Arr(items) => Node::Arr(items),
            Coll::Obj(props) => Node::Obj(props),
        };
    }

    /// An anchor found in `anchors`, else (a cyclic alias) an enclosing
    /// collection still being parsed, innermost first.
    fn resolve_alias(&mut self, name: StringRange) -> Result<Expr, ParseError> {
        let name = name.slice(self.input);
        if let Some(node) = self.anchors.get(name) {
            return Ok(*node);
        }
        let input = self.input;
        let Some(open) = self.open_collections.iter().rev().find(|open| open.anchor.slice(input) == name).copied() else {
            return Err(ParseError::UnresolvedAlias);
        };
        // Bun.YAML.parse allows cyclic aliases.
        self.has_cyclic_alias = true;
        Ok(open.node)
    }

    fn is_open_collection(&self, node: Expr) -> bool {
        matches!(self.nodes[node.0], Node::Arr(_) | Node::Obj(_)) && self.open_collections.iter().any(|open| open.node == node)
    }

    // ── s-l+block-indented ──

    /// [185] `s-l+block-indented(n, c)` dispatch shared by the block-mapping
    /// value (`:`), explicit key (`?`), and block-sequence item (`-`) paths.
    /// The current token is the post-indicator token.
    fn parse_block_indented(&mut self, n: Indent, indicator_line: Line, _indicator_start: Pos, kind: BlockIndentedKind) -> Result<Expr, ParseError> {
        let mut value_tag: Option<Token> = None;
        let mut value_anchor: Option<PendingAnchor> = None;

        let in_flow = matches!(self.context.get(), Context::FlowIn | Context::FlowKey);

        loop {
            // [196] a token on a later line at indent ≤ n belongs to the
            // parent; [201] a nested block sequence may sit at indent n in
            // BLOCK-OUT, but needs n+1 in BLOCK-IN.
            if !in_flow && self.token.line != indicator_line {
                let belongs_to_parent = if matches!(self.token.data, TokenData::SequenceEntry) && kind != BlockIndentedKind::SeqEntry {
                    self.token.indent < n
                } else {
                    self.token.indent <= n
                };
                if belongs_to_parent {
                    // A plain single-line scalar scanned under `value_tag`
                    // is re-scanned tag-neutral for the parent.
                    if value_tag.is_some() && matches!(&self.token.data, TokenData::Scalar(TokenScalar { style: ScalarStyle::Plain { multiline: false }, .. })) {
                        self.pos = self.token.start;
                        self.line = self.token.line;
                        self.line_indent = self.token.indent;
                        self.scan(ScanOptions::default())?;
                    }
                    return Ok(self.props_to_e_node(&value_tag, value_anchor));
                }
            }

            match self.token.data {
                TokenData::Anchor(name) if value_anchor.is_none() => {
                    value_anchor = Some(PendingAnchor { name, line: self.token.line });
                }
                TokenData::Tag(_) if value_tag.is_none() => {
                    value_tag = Some(self.token.clone());
                }
                // [185] a compact construct on the indicator's line must be at
                // indent ≥ n+1 via s-indent (spaces only).
                TokenData::SequenceEntry | TokenData::MappingKey if self.token.line == indicator_line && (self.token.indent <= n || self.tab_after_indent) => {
                    return Err(if self.tab_after_indent { ParseError::TabIndentation } else { ParseError::UnexpectedToken });
                }
                // [149] e-node pair value in flow (`"a":,` / `"a":]`).
                TokenData::CollectEntry | TokenData::SequenceEnd
                    if kind == (BlockIndentedKind::MapValue { flow_pair_allowed: true }) && matches!(self.context.get(), Context::FlowIn | Context::FlowKey) =>
                {
                    return Ok(self.props_to_e_node(&value_tag, value_anchor));
                }
                _ => {
                    return self.parse_node(ParseNodeOptions {
                        current_mapping_indent: Some(n),
                        explicit_mapping_key: kind == BlockIndentedKind::MapExplicitKey,
                        scanned_tag: value_tag,
                        scanned_anchor: value_anchor,
                        ..Default::default()
                    });
                }
            }

            // recorded a property — re-dispatch on what follows
            let tag = value_tag.as_ref().map_or(NodeTag::None, Token::tag);
            self.scan(tagged(tag))?;
        }
    }

    /// [161] e-scalar with a property's tag resolved and anchor registered.
    fn props_to_e_node(&mut self, tag: &Option<Token>, anchor: Option<PendingAnchor>) -> Expr {
        let resolved_tag = tag.as_ref().map_or(NodeTag::None, Token::tag);
        let e_node = self.resolve_null(resolved_tag);
        if let Some(anchor) = anchor {
            self.bind_anchor(anchor, e_node);
        }
        e_node
    }

    /// Charges the budget for every node reachable from `root`, once per path.
    fn charge_alias_expansion(&mut self, root: Expr) -> Result<(), ParseError> {
        enum Visit {
            Enter(Expr),
            Exit(Expr),
        }
        let is_collection = |nodes: &[Node], e: Expr| matches!(nodes[e.0], Node::Arr(_) | Node::Obj(_));
        if !is_collection(&self.nodes, root) {
            return self.charge_alias_node();
        }
        let mut on_path: Option<HashSet<Expr>> = self.has_cyclic_alias.then(HashSet::new);
        let mut stack = vec![Visit::Enter(root)];
        while let Some(visit) = stack.pop() {
            let node = match visit {
                Visit::Enter(node) => node,
                Visit::Exit(id) => {
                    if let Some(on_path) = &mut on_path {
                        on_path.remove(&id);
                    }
                    continue;
                }
            };
            self.charge_alias_node()?;
            if let Some(on_path) = &mut on_path {
                if is_collection(&self.nodes, node) {
                    if on_path.contains(&node) {
                        continue;
                    }
                    on_path.insert(node);
                    stack.push(Visit::Exit(node));
                }
            }
            match &self.nodes[node.0] {
                Node::Arr(items) => stack.extend(items.iter().map(|i| Visit::Enter(*i))),
                Node::Obj(props) => {
                    for p in props {
                        stack.push(Visit::Enter(p.key));
                        stack.push(Visit::Enter(p.value));
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn charge_alias_node(&mut self) -> Result<(), ParseError> {
        self.alias_expansion_budget = self.alias_expansion_budget.checked_sub(1).ok_or(ParseError::ExcessiveAliasing)?;
        Ok(())
    }

    fn parse_node(&mut self, opts: ParseNodeOptions) -> Result<Expr, ParseError> {
        if self.depth >= MAX_DEPTH {
            return Err(ParseError::StackOverflow);
        }
        self.depth += 1;
        let r = self.parse_node_inner(opts);
        self.depth -= 1;
        r
    }

    fn parse_node_inner(&mut self, opts: ParseNodeOptions) -> Result<Expr, ParseError> {
        // c-ns-properties
        let mut node_props = NodeProperties::default();

        if let Some(tag) = opts.scanned_tag {
            node_props.set_tag(tag)?;
        }
        if let Some(anchor) = opts.scanned_anchor {
            node_props.set_anchor(anchor)?;
        }

        let node: Expr = 'node: loop {
            match &self.token.data {
                TokenData::Eof | TokenData::DocumentStart | TokenData::DocumentEnd => {
                    break 'node self.null();
                }

                TokenData::Anchor(name) => {
                    let name = *name;
                    node_props.set_anchor(PendingAnchor { name, line: self.token.line })?;
                    self.scan(tagged(node_props.tag()))?;
                    continue;
                }

                TokenData::Tag(tag) => {
                    let tag = *tag;
                    node_props.set_tag(self.token.clone())?;
                    self.scan(tagged(tag))?;
                    continue;
                }

                TokenData::Alias(alias) => {
                    let alias = *alias;
                    let alias_indent = self.token.indent;
                    let alias_line = self.token.line;
                    let alias_tab_after_indent = self.tab_after_indent;

                    if node_props.has_anchor.as_ref().is_some_and(|a| a.line == alias_line) {
                        return Err(ParseError::UnexpectedToken);
                    }
                    if node_props.has_tag.as_ref().is_some_and(|t| t.line == alias_line) {
                        return Err(ParseError::UnexpectedToken);
                    }

                    let copy = self.resolve_alias(alias)?;

                    self.charge_alias_expansion(copy)?;

                    self.scan(ScanOptions::default())?;

                    if matches!(self.token.data, TokenData::MappingValue) {
                        if self.token.indent < alias_indent || (opts.explicit_mapping_key && alias_line != self.token.line && self.token.indent <= alias_indent) {
                            break 'node copy;
                        }
                        if self.context.get() == Context::FlowKey {
                            return Ok(copy);
                        }
                        // [154] ns-s-implicit-yaml-key uses s-separate-in-line (same line only).
                        if alias_line != self.token.line && !opts.explicit_mapping_key {
                            return Err(ParseError::MultilineImplicitKey);
                        }
                        // [192] implicit key sits at s-indent(n) (spaces only).
                        if alias_tab_after_indent && matches!(self.context.get(), Context::BlockOut | Context::BlockIn) {
                            return Err(ParseError::TabIndentation);
                        }
                        if opts.current_mapping_indent == Some(alias_indent) {
                            return Ok(copy);
                        }
                        // [147] flow-map value is ns-flow-node, not a pair.
                        if self.context.get() == Context::FlowIn && !opts.flow_pair_allowed {
                            return Ok(copy);
                        }
                        let anchor = node_props.take_block_mapping_anchor(alias_line)?;
                        return self.parse_block_mapping(anchor, copy, alias_indent, alias_line, opts.flow_pair_allowed);
                    }

                    break 'node copy;
                }

                TokenData::SequenceStart => {
                    let sequence_indent = self.token.indent;
                    let sequence_line = self.token.line;
                    let sequence_tab_after_indent = self.tab_after_indent;
                    let anchor = node_props.take_flow_node_anchor(sequence_line);
                    let json_key = self.maybe_set_json_key(opts.flow_pair_allowed);
                    let seq = self.parse_flow_sequence(anchor);
                    self.unset_json_key(json_key);
                    let seq = seq?;

                    if matches!(self.token.data, TokenData::MappingValue) {
                        if self.token.indent < sequence_indent || (opts.explicit_mapping_key && sequence_line != self.token.line && self.token.indent <= sequence_indent) {
                            break 'node seq;
                        }
                        if self.context.get() == Context::FlowKey {
                            break 'node seq;
                        }
                        if sequence_line != self.token.line && !opts.explicit_mapping_key {
                            return Err(ParseError::MultilineImplicitKey);
                        }
                        if sequence_tab_after_indent && matches!(self.context.get(), Context::BlockOut | Context::BlockIn) {
                            return Err(ParseError::TabIndentation);
                        }
                        if opts.current_mapping_indent == Some(sequence_indent) {
                            break 'node seq;
                        }
                        if self.context.get() == Context::FlowIn && !opts.flow_pair_allowed {
                            break 'node seq;
                        }
                        let anchor = node_props.take_block_mapping_anchor(sequence_line)?;
                        return self.parse_block_mapping(anchor, seq, sequence_indent, sequence_line, opts.flow_pair_allowed);
                    }

                    break 'node seq;
                }

                TokenData::CollectEntry | TokenData::SequenceEnd | TokenData::MappingEnd => {
                    if node_props.has_anchor_or_tag() {
                        break 'node self.null();
                    }
                    return Err(ParseError::UnexpectedToken);
                }

                TokenData::SequenceEntry => {
                    if node_props.anchor_line() == Some(self.token.line) {
                        return Err(ParseError::UnexpectedToken);
                    }
                    if node_props.tag_line() == Some(self.token.line) {
                        return Err(ParseError::UnexpectedToken);
                    }
                    let anchor = node_props.has_anchor.take();
                    break 'node self.parse_block_sequence(anchor)?;
                }

                TokenData::MappingStart => {
                    let mapping_indent = self.token.indent;
                    let mapping_line = self.token.line;
                    let mapping_tab_after_indent = self.tab_after_indent;
                    let anchor = node_props.take_flow_node_anchor(mapping_line);

                    let json_key = self.maybe_set_json_key(opts.flow_pair_allowed);
                    let map = self.parse_flow_mapping(anchor);
                    self.unset_json_key(json_key);
                    let map = map?;

                    if matches!(self.token.data, TokenData::MappingValue) {
                        if self.token.indent < mapping_indent || (opts.explicit_mapping_key && mapping_line != self.token.line && self.token.indent <= mapping_indent) {
                            break 'node map;
                        }
                        if self.context.get() == Context::FlowKey {
                            break 'node map;
                        }
                        if mapping_line != self.token.line && !opts.explicit_mapping_key {
                            return Err(ParseError::MultilineImplicitKey);
                        }
                        if mapping_tab_after_indent && matches!(self.context.get(), Context::BlockOut | Context::BlockIn) {
                            return Err(ParseError::TabIndentation);
                        }
                        if opts.current_mapping_indent == Some(mapping_indent) {
                            break 'node map;
                        }
                        if self.context.get() == Context::FlowIn && !opts.flow_pair_allowed {
                            break 'node map;
                        }
                        let anchor = node_props.take_block_mapping_anchor(mapping_line)?;
                        break 'node self.parse_block_mapping(anchor, map, mapping_indent, mapping_line, opts.flow_pair_allowed)?;
                    }
                    break 'node map;
                }

                TokenData::MappingKey => {
                    if matches!(self.context.get(), Context::FlowIn | Context::FlowKey) {
                        return Err(ParseError::UnexpectedToken);
                    }
                    // [195] each `?` sits at s-indent(n) (spaces only).
                    if self.tab_after_indent {
                        return Err(ParseError::TabIndentation);
                    }

                    let mapping_start = self.token.start;
                    let mapping_indent = self.token.indent;
                    let mapping_line = self.token.line;

                    // A subsequent key of the enclosing mapping.
                    if opts.current_mapping_indent == Some(mapping_indent) {
                        return self.parse_block_explicit_key(mapping_start, mapping_indent, mapping_line);
                    }

                    // The first key of a new mapping: the node exists before
                    // its key is parsed so the key may alias it.
                    let flow_pair_allowed = opts.flow_pair_allowed;
                    let anchor = node_props.has_anchor.take();
                    break 'node self.parse_collection(anchor, true, |p| {
                        let key = p.parse_block_explicit_key(mapping_start, mapping_indent, mapping_line)?;
                        p.parse_block_mapping_entries(key, mapping_indent, mapping_line, flow_pair_allowed).map(Coll::Obj)
                    })?;
                }

                TokenData::MappingValue => {
                    if self.context.get() == Context::FlowKey {
                        break 'node self.null();
                    }
                    // [195] block `:` (e-node key) sits at s-indent(n) only.
                    if self.tab_after_indent && self.context.get() != Context::FlowIn {
                        return Err(ParseError::TabIndentation);
                    }
                    if opts.current_mapping_indent == Some(self.token.indent) {
                        break 'node self.null();
                    }
                    // [200]/[193] a property on the `:` line is the e-node key's.
                    let colon_line = self.token.line;
                    let key_tag = if node_props.tag_line() == Some(colon_line) { node_props.take_tag() } else { NodeTag::None };
                    let first_key = self.resolve_null(key_tag);

                    let anchors = node_props.take_implicit_key_anchors(colon_line)?;
                    if let Some(key_anchor) = anchors.key_anchor {
                        self.bind_anchor(key_anchor, first_key);
                    }

                    let indent = self.token.indent;
                    break 'node self.parse_block_mapping(anchors.mapping_anchor, first_key, indent, colon_line, opts.flow_pair_allowed)?;
                }

                TokenData::Scalar(_) => {
                    let scalar_indent = self.token.indent;
                    let scalar_line = self.token.line;
                    let scalar_tab_after_indent = self.tab_after_indent;

                    let TokenData::Scalar(scalar) = std::mem::replace(&mut self.token.data, TokenData::Eof) else { unreachable!() };

                    let json_key = scalar.style == ScalarStyle::Quoted && self.maybe_set_json_key(opts.flow_pair_allowed);
                    let r = self.scan(ScanOptions { tag: node_props.tag(), outside_context: true, ..Default::default() });
                    self.unset_json_key(json_key);
                    r?;

                    if matches!(self.token.data, TokenData::MappingValue) {
                        // this might be the start of a new object with an implicit key
                        if self.token.indent < scalar_indent || (opts.explicit_mapping_key && scalar_line != self.token.line && self.token.indent <= scalar_indent) {
                            // `:` belongs to an outer construct.
                            break 'node self.scalar_to_expr(scalar.data);
                        }
                        // [192] the key is at s-indent(n) (spaces only).
                        if scalar_tab_after_indent && matches!(self.context.get(), Context::BlockOut | Context::BlockIn) {
                            return Err(ParseError::TabIndentation);
                        }
                        if opts.current_mapping_indent == Some(scalar_indent) {
                            break 'node self.scalar_to_expr(scalar.data);
                        }

                        match self.context.get() {
                            Context::FlowKey => break 'node self.scalar_to_expr(scalar.data),
                            Context::FlowIn | Context::BlockOut | Context::BlockIn => {
                                if scalar_line != self.token.line && !opts.explicit_mapping_key {
                                    return Err(ParseError::MultilineImplicitKey);
                                }
                            }
                        }

                        // [147] flow-map value is ns-flow-node, not a pair.
                        if self.context.get() == Context::FlowIn && !opts.flow_pair_allowed {
                            break 'node self.scalar_to_expr(scalar.data);
                        }

                        let implicit_key = self.scalar_to_expr(scalar.data);

                        let anchors = node_props.take_implicit_key_anchors(scalar_line)?;
                        if let Some(key_anchor) = anchors.key_anchor {
                            self.bind_anchor(key_anchor, implicit_key);
                        }

                        return self.parse_block_mapping(anchors.mapping_anchor, implicit_key, scalar_indent, scalar_line, opts.flow_pair_allowed);
                    }

                    break 'node self.scalar_to_expr(scalar.data);
                }

                TokenData::Directive | TokenData::Reserved => return Err(ParseError::UnexpectedToken),
            }
        };

        // Whatever was not claimed above belongs to `node`.
        let tag = node_props.tag();
        let NodeProperties { has_anchor, has_tag: _, has_mapping_anchor, has_mapping_tag } = node_props;

        if has_mapping_anchor.is_some() {
            return Err(ParseError::MultipleAnchors);
        }
        if let Some(mapping_tag) = has_mapping_tag {
            self.token = mapping_tag;
            return Err(ParseError::MultipleTags);
        }

        let resolved = match self.nodes[node.0] {
            Node::Null => self.resolve_null(tag),
            _ => node,
        };

        if let Some(anchor) = has_anchor {
            self.bind_anchor(anchor, resolved);
        }

        Ok(resolved)
    }

    fn fold_lines(&mut self) -> usize {
        let mut total = 0;
        let mut c = self.next();
        loop {
            match c {
                b'\r' => {
                    if self.peek(1) == b'\n' {
                        self.inc(1);
                    }
                    c = b'\n';
                }
                b'\n' => {
                    total += 1;
                    self.newline();
                    self.inc(1);
                    c = self.next();
                }
                b' ' => {
                    let mut indent = 1;
                    self.inc(1);
                    while self.next() == b' ' {
                        self.inc(1);
                        indent += 1;
                    }
                    self.line_indent = indent;
                    if self.next() == b'\t' {
                        self.tab_after_indent = true;
                    }
                    self.skip_s_white();
                    c = self.next();
                }
                b'\t' => {
                    // there's no indentation, but we still skip the whitespace
                    self.tab_after_indent = true;
                    self.inc(1);
                    self.skip_s_white();
                    c = self.next();
                }
                _ => return total,
            }
        }
    }

    // ── scanPlainScalar ──

    fn scan_plain_scalar(&mut self, opts: ScanOptions) -> Result<Token, ParseError> {
        let mut ctx = ScalarResolverCtx {
            str_builder: StringBuilder::new(),
            resolved: false,
            scalar: None,
            tag: opts.tag,
            resolved_scalar_len: 0,
            start: self.pos,
            line: self.line,
            line_indent: self.line_indent,
            multiline: false,
        };
        let input = self.input;

        let mut c = self.next();
        loop {
            match c {
                0 => {
                    if !self.is_eof() {
                        return Err(ParseError::UnexpectedCharacter);
                    }
                    return Ok(ctx.done());
                }

                b'-' => {
                    // [203] c-directives-end is line-starting at column 0.
                    if self.is_at_line_start() && self.line_indent == 0 && self.remain_starts_with(b"---") && self.is_any_or_eof_at(b" \t\n\r", 3) {
                        return Ok(ctx.done());
                    }
                    let first = !ctx.resolved && ctx.str_builder.len() == 0;
                    let pos = self.pos;
                    ctx.append_source(self, b'-', pos);
                    self.inc(1);
                    if first {
                        ctx.try_resolve_number(self, FirstChar::Negative);
                    }
                    c = self.next();
                }

                b'.' => {
                    if self.is_at_line_start() && self.line_indent == 0 && self.remain_starts_with(b"...") && self.is_any_or_eof_at(b" \t\n\r", 3) {
                        return Ok(ctx.done());
                    }

                    if !ctx.resolved && ctx.str_builder.len() == 0 {
                        match self.peek(1) {
                            b'n' | b'N' | b'i' | b'I' => {
                                let pos = self.pos;
                                ctx.append_source(self, b'.', pos);
                                self.inc(1);
                                ctx.try_resolve_number(self, FirstChar::Dot);
                            }
                            _ => ctx.try_resolve_number(self, FirstChar::Other),
                        }
                        c = self.next();
                        continue;
                    }

                    let pos = self.pos;
                    ctx.append_source(self, b'.', pos);
                    self.inc(1);
                    c = self.next();
                }

                b':' => {
                    if self.is_s_white_or_b_char_or_eof_at(1) {
                        return Ok(ctx.done());
                    }
                    match self.context.get() {
                        Context::BlockOut | Context::BlockIn => {}
                        // [130] in flow context `:` is ns-plain-char only when
                        // not followed by c-flow-indicator.
                        Context::FlowIn | Context::FlowKey => {
                            if is_c_flow_indicator(self.peek(1)) {
                                return Ok(ctx.done());
                            }
                        }
                    }
                    let pos = self.pos;
                    ctx.append_source(self, b':', pos);
                    self.inc(1);
                    c = self.next();
                }

                b'#' => {
                    if self.is_at_line_start() || matches!(input[self.pos - 1], b' ' | b'\t' | b'\r' | b'\n') {
                        return Ok(ctx.done());
                    }
                    let pos = self.pos;
                    ctx.append_source(self, b'#', pos);
                    self.inc(1);
                    c = self.next();
                }

                b',' | b'[' | b']' | b'{' | b'}' => {
                    match self.context.get() {
                        Context::BlockIn | Context::BlockOut => {}
                        Context::FlowIn | Context::FlowKey => return Ok(ctx.done()),
                    }
                    let pos = self.pos;
                    ctx.append_source(self, c, pos);
                    self.inc(1);
                    c = self.next();
                }

                b' ' | b'\t' => {
                    ctx.append_source_whitespace(c, self.pos);
                    self.inc(1);
                    c = self.next();
                }

                b'\r' => {
                    if self.peek(1) == b'\n' {
                        self.inc(1);
                    }
                    c = b'\n';
                }

                b'\n' => {
                    self.newline();
                    self.inc(1);

                    let lines = self.fold_lines();

                    if let Some(&block_indent) = self.block_indents.last() {
                        match self.line_indent.cmp(&block_indent) {
                            // continue (whitespace already stripped)
                            Ordering::Greater => {}
                            // end here. this is the start of a new value.
                            Ordering::Less | Ordering::Equal => return Ok(ctx.done()),
                        }
                    }

                    // clear the leading whitespace before the newline.
                    ctx.str_builder.clear_whitespace();

                    if lines == 0 && !self.is_eof() {
                        ctx.append_whitespace(b' ');
                    }

                    ctx.append_whitespace_n_times(b'\n', lines);

                    c = self.next();
                }

                _ => {
                    if ctx.resolved || ctx.str_builder.len() != 0 {
                        let start = self.pos;
                        self.inc(1);
                        ctx.append_source(self, c, start);
                        c = self.next();
                        continue;
                    }

                    // first non-whitespace
                    let start = self.pos;
                    let resolved: Option<(&[u8], NodeScalar)> = match c {
                        b'n' => self.input[start..].starts_with(b"null").then_some((b"null".as_slice(), NodeScalar::Null)),
                        b'N' => {
                            if self.input[start..].starts_with(b"Null") {
                                Some((b"Null".as_slice(), NodeScalar::Null))
                            } else if self.input[start..].starts_with(b"NULL") {
                                Some((b"NULL".as_slice(), NodeScalar::Null))
                            } else {
                                None
                            }
                        }
                        b'~' => Some((b"~".as_slice(), NodeScalar::Null)),
                        b't' => self.input[start..].starts_with(b"true").then_some((b"true".as_slice(), NodeScalar::Boolean(true))),
                        b'T' => {
                            if self.input[start..].starts_with(b"True") {
                                Some((b"True".as_slice(), NodeScalar::Boolean(true)))
                            } else if self.input[start..].starts_with(b"TRUE") {
                                Some((b"TRUE".as_slice(), NodeScalar::Boolean(true)))
                            } else {
                                None
                            }
                        }
                        b'f' => self.input[start..].starts_with(b"false").then_some((b"false".as_slice(), NodeScalar::Boolean(false))),
                        b'F' => {
                            if self.input[start..].starts_with(b"False") {
                                Some((b"False".as_slice(), NodeScalar::Boolean(false)))
                            } else if self.input[start..].starts_with(b"FALSE") {
                                Some((b"FALSE".as_slice(), NodeScalar::Boolean(false)))
                            } else {
                                None
                            }
                        }
                        b'-' | b'+' => {
                            let first = if c == b'-' { FirstChar::Negative } else { FirstChar::Positive };
                            ctx.append_source(self, c, start);
                            self.inc(1);
                            ctx.try_resolve_number(self, first);
                            c = self.next();
                            continue;
                        }
                        b'0'..=b'9' => {
                            ctx.try_resolve_number(self, FirstChar::Other);
                            c = self.next();
                            continue;
                        }
                        b'.' => unreachable!("handled above"),
                        _ => None,
                    };
                    match resolved {
                        Some((word, scalar)) => {
                            ctx.resolve(input, scalar, start, word);
                            self.inc(word.len());
                        }
                        None => {
                            self.inc(1);
                            ctx.append_source(self, c, start);
                        }
                    }
                    c = self.next();
                }
            }
        }
    }

    // ── block scalars ──

    fn scan_block_header(&mut self) -> Result<(Option<u8>, Chomp), ParseError> {
        let mut indent_indicator: Option<u8> = None;
        let mut chomp: Option<Chomp> = None;

        let mut c = self.next();
        loop {
            match c {
                0 => {
                    if !self.is_eof() {
                        return Err(ParseError::UnexpectedCharacter);
                    }
                    return Ok((indent_indicator, chomp.unwrap_or(Chomp::Clip)));
                }
                b'1'..=b'9' => {
                    if indent_indicator.is_some() {
                        return Err(ParseError::UnexpectedCharacter);
                    }
                    indent_indicator = Some(c - b'0');
                    self.inc(1);
                    c = self.next();
                }
                b'-' | b'+' => {
                    if chomp.is_some() {
                        return Err(ParseError::UnexpectedCharacter);
                    }
                    chomp = Some(if c == b'-' { Chomp::Strip } else { Chomp::Keep });
                    self.inc(1);
                    c = self.next();
                }
                b' ' | b'\t' => {
                    self.inc(1);
                    self.skip_s_white();
                    if self.next() == b'#' {
                        self.inc(1);
                        while !self.is_b_char_or_eof() {
                            if self.next() == 0 {
                                return Err(ParseError::UnexpectedCharacter);
                            }
                            self.inc(1);
                        }
                    }
                    c = self.next();
                }
                b'\r' => {
                    if self.peek(1) == b'\n' {
                        self.inc(1);
                    }
                    c = b'\n';
                }
                b'\n' => {
                    // the first newline is always excluded from a literal
                    self.newline();
                    self.inc(1);
                    if self.next() == b'\t' {
                        // tab for indentation
                        return Err(ParseError::TabIndentation);
                    }
                    return Ok((indent_indicator, chomp.unwrap_or(Chomp::Clip)));
                }
                _ => return Err(ParseError::UnexpectedCharacter),
            }
        }
    }

    fn scan_auto_indented_literal_scalar(&mut self, indent_indicator: Option<u8>, chomp: Chomp, folded: bool, start: Pos, line: Line) -> Result<Token, ParseError> {
        let explicit_indent: Option<Indent> = indent_indicator.map(|n| self.block_indents.last().copied().unwrap_or(0) + usize::from(n));

        let mut ctx = LiteralScalarCtx {
            chomp,
            text: Vec::new(),
            folded,
            start,
            line,
            leading_newlines: 0,
            content_indent: explicit_indent.unwrap_or(0),
            max_leading_indent: 0,
            explicit_indent: explicit_indent.is_some(),
            prev_more_indented: false,
            cur_more_indented: false,
        };

        // Phase 1: find content_indent and first non-ws char
        let mut consumed_indent_this_line = false;
        let (content_indent, first): (Indent, u8) = 'phase1: loop {
            let c = self.next();
            match c {
                0 => {
                    if !self.is_eof() {
                        return Err(ParseError::UnexpectedCharacter);
                    }
                    // trailing indentation at EOF without a final break counts
                    // as one trailing empty line for chomping.
                    if consumed_indent_this_line {
                        ctx.leading_newlines += 1;
                    }
                    if explicit_indent.is_none() {
                        ctx.content_indent = self.line_indent;
                    }
                    return Ok(ctx.done());
                }
                b'\r' | b'\n' => {
                    if c == b'\r' && self.peek(1) == b'\n' {
                        self.inc(1);
                    }
                    self.newline();
                    self.inc(1);
                    if self.next() == b'\t' {
                        return Err(ParseError::TabIndentation);
                    }
                    ctx.leading_newlines += 1;
                    consumed_indent_this_line = false;
                }
                b' ' => {
                    let mut indent = 1;
                    self.inc(1);
                    if let Some(ci) = explicit_indent {
                        while indent < ci && self.next() == b' ' {
                            indent += 1;
                            self.inc(1);
                        }
                        self.line_indent = indent;
                        if indent >= ci {
                            consumed_indent_this_line = true;
                        }
                        if matches!(self.next(), 0 | b'\n' | b'\r') {
                            continue;
                        }
                        break 'phase1 (ci, self.next());
                    }
                    consumed_indent_this_line = true;
                    while self.next() == b' ' {
                        indent += 1;
                        self.inc(1);
                    }
                    if ctx.max_leading_indent < indent {
                        ctx.max_leading_indent = indent;
                    }
                    self.line_indent = indent;
                }
                c => {
                    if let Some(ci) = explicit_indent {
                        break 'phase1 (ci, c);
                    }
                    break 'phase1 (self.line_indent, c);
                }
            }
        };
        ctx.content_indent = content_indent;
        ctx.cur_more_indented = matches!(first, b' ' | b'\t');
        if first == b'\t' {
            self.tab_after_indent = true;
        }

        // A line is part of the body iff its indentation is >= content_indent
        // and strictly > the parent block's indent.
        let min_indent = match self.block_indents.last() {
            Some(&b) => content_indent.max(b + 1),
            None => content_indent,
        };

        // Phase 2: scan body
        let mut c = first;
        loop {
            match c {
                0 => {
                    if !self.is_eof() {
                        return Err(ParseError::UnexpectedCharacter);
                    }
                    return Ok(ctx.done());
                }
                b'\r' => {
                    if self.peek(1) == b'\n' {
                        self.inc(1);
                    }
                    c = b'\n';
                }
                b'\n' => {
                    ctx.leading_newlines += 1;
                    self.newline();
                    self.inc(1);
                    loop {
                        let nc = self.next();
                        match nc {
                            b'\r' | b'\n' => {
                                if nc == b'\r' && self.peek(1) == b'\n' {
                                    self.inc(1);
                                }
                                ctx.leading_newlines += 1;
                                self.newline();
                                self.inc(1);
                                if self.next() == b'\t' {
                                    return Err(ParseError::TabIndentation);
                                }
                            }
                            b' ' => {
                                let mut indent = 0;
                                while indent < ctx.content_indent && self.next() == b' ' {
                                    indent += 1;
                                    self.inc(1);
                                }
                                self.line_indent = indent;
                                let nc = self.next();
                                ctx.cur_more_indented = matches!(nc, b' ' | b'\t');
                                if nc == b'\t' {
                                    self.tab_after_indent = true;
                                }
                                c = nc;
                                break;
                            }
                            other => {
                                ctx.cur_more_indented = other == b'\t';
                                if other == b'\t' {
                                    self.tab_after_indent = true;
                                }
                                c = other;
                                break;
                            }
                        }
                    }
                }
                b'-' | b'.' => {
                    let marker: &[u8] = if c == b'-' { b"---" } else { b"..." };
                    if self.is_at_line_start() && self.line_indent == 0 && self.remain_starts_with(marker) && self.is_any_or_eof_at(b" \t\n\r", 3) {
                        return Ok(ctx.done());
                    }
                    if self.line_indent < min_indent {
                        return Ok(ctx.done());
                    }
                    ctx.append(c)?;
                    self.inc(1);
                    c = self.next();
                }
                _ => {
                    if self.line_indent < min_indent {
                        return Ok(ctx.done());
                    }
                    let unit = self.next();
                    ctx.append(unit)?;
                    self.inc(1);
                    c = self.next();
                }
            }
        }
    }

    fn scan_literal_scalar(&mut self, folded: bool) -> Result<Token, ParseError> {
        let start = self.pos;
        let line = self.line;
        let (indent_indicator, chomp) = self.scan_block_header()?;
        self.scan_auto_indented_literal_scalar(indent_indicator, chomp, folded, start, line)
    }

    // ── quoted scalars ──

    fn scan_single_quoted_scalar(&mut self) -> Result<Token, ParseError> {
        self.scan_quoted_scalar(b'\'')
    }

    fn scan_double_quoted_scalar(&mut self) -> Result<Token, ParseError> {
        self.scan_quoted_scalar(b'"')
    }

    /// scanSingleQuotedScalar and scanDoubleQuotedScalar, which differ only in
    /// how a quote ends them and in the double-quoted escapes.
    fn scan_quoted_scalar(&mut self, quote: u8) -> Result<Token, ParseError> {
        let start = self.pos;
        let scalar_line = self.line;
        let scalar_indent = self.line_indent;
        let mut text: Vec<u8> = Vec::new();
        let done = |text: Vec<u8>| Token {
            start,
            indent: scalar_indent,
            line: scalar_line,
            data: TokenData::Scalar(TokenScalar { style: ScalarStyle::Quoted, data: NodeScalar::String(YamlString::List(text)) }),
        };

        loop {
            let c = self.next();
            match c {
                0 => return Err(ParseError::UnexpectedCharacter),
                b'.' => {
                    if self.is_at_line_start() && self.remain_starts_with(b"...") && self.is_s_white_or_b_char_at(3) {
                        return Err(ParseError::UnexpectedDocumentEnd);
                    }
                    text.push(b'.');
                    self.inc(1);
                }
                b'-' => {
                    if self.is_at_line_start() && self.remain_starts_with(b"---") && self.is_s_white_or_b_char_at(3) {
                        return Err(ParseError::UnexpectedDocumentStart);
                    }
                    text.push(b'-');
                    self.inc(1);
                }
                b'\r' | b'\n' => {
                    self.newline();
                    self.inc(1);
                    match self.fold_lines() {
                        0 => text.push(b' '),
                        lines => text.extend(std::iter::repeat_n(b'\n', lines)),
                    }
                    if let Some(&block_indent) = self.block_indents.last() {
                        if self.line_indent <= block_indent {
                            return Err(ParseError::UnexpectedCharacter);
                        }
                    }
                }
                b' ' | b'\t' => {
                    let off = self.pos;
                    self.inc(1);
                    self.skip_s_white();
                    if !self.is_b_char() {
                        text.extend_from_slice(&self.input[off..self.pos]);
                    }
                }
                b'\'' if quote == b'\'' => {
                    self.inc(1);
                    if self.next() == b'\'' {
                        text.push(b'\'');
                        self.inc(1);
                        continue;
                    }
                    return Ok(done(text));
                }
                b'"' if quote == b'"' => {
                    self.inc(1);
                    return Ok(done(text));
                }
                b'\\' if quote == b'"' => {
                    self.inc(1);
                    match self.next() {
                        b'\r' | b'\n' => {
                            self.newline();
                            self.inc(1);
                            let lines = self.fold_lines();
                            if let Some(&block_indent) = self.block_indents.last() {
                                if self.line_indent <= block_indent {
                                    return Err(ParseError::UnexpectedCharacter);
                                }
                            }
                            text.extend(std::iter::repeat_n(b'\n', lines));
                            self.skip_s_white();
                            continue;
                        }
                        // escaped whitespace
                        b' ' => text.push(b' '),
                        b'\t' => text.push(b'\t'),
                        b'0' => text.push(0),
                        b'a' => text.push(0x07),
                        b'b' => text.push(0x08),
                        b't' => text.push(b'\t'),
                        b'n' => text.push(b'\n'),
                        b'v' => text.push(0x0B),
                        b'f' => text.push(0x0C),
                        b'r' => text.push(0x0D),
                        b'e' => text.push(0x1B),
                        b'"' => text.push(b'"'),
                        b'/' => text.push(b'/'),
                        b'\\' => text.push(b'\\'),
                        b'N' => text.extend_from_slice(&[0xC2, 0x85]),
                        b'_' => text.extend_from_slice(&[0xC2, 0xA0]),
                        b'L' => text.extend_from_slice(&[0xE2, 0x80, 0xA8]),
                        b'P' => text.extend_from_slice(&[0xE2, 0x80, 0xA9]),
                        b'x' => self.decode_hex_code_point(Escape::X, &mut text)?,
                        b'u' => self.decode_hex_code_point(Escape::LowerU, &mut text)?,
                        b'U' => self.decode_hex_code_point(Escape::UpperU, &mut text)?,
                        _ => return Err(ParseError::UnexpectedCharacter),
                    }
                    self.inc(1);
                }
                _ => {
                    text.push(c);
                    self.inc(1);
                }
            }
        }
    }

    fn read_hex_digits(&mut self, count: u8) -> Result<u32, ParseError> {
        let mut value: u32 = 0;
        for _ in 0..count {
            self.inc(1);
            let digit = (self.next() as char).to_digit(16).ok_or(ParseError::UnexpectedCharacter)?;
            value = value * 16 + digit;
        }
        Ok(value)
    }

    fn decode_hex_code_point(&mut self, escape: Escape, text: &mut Vec<u8>) -> Result<(), ParseError> {
        let mut cp = self.read_hex_digits(escape as u8)?;
        if cp > 0x10_FFFF {
            return Err(ParseError::UnexpectedCharacter);
        }
        // A `\uD8xx\uDCxx` surrogate pair; lone surrogates remain an error.
        if (0xD800..=0xDFFF).contains(&cp) {
            if escape != Escape::LowerU || !(0xD800..=0xDBFF).contains(&cp) || self.peek(1) != b'\\' || self.peek(2) != b'u' {
                return Err(ParseError::UnexpectedCharacter);
            }
            self.inc(2);
            let low = self.read_hex_digits(Escape::LowerU as u8)?;
            if !(0xDC00..=0xDFFF).contains(&(low & 0xFFFF)) {
                return Err(ParseError::UnexpectedCharacter);
            }
            cp = 0x10000 + ((cp - 0xD800) << 10) + ((low & 0xFFFF) - 0xDC00);
        }
        let ch = char::from_u32(cp).ok_or(ParseError::UnexpectedCharacter)?;
        let mut buf = [0u8; 4];
        text.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
        Ok(())
    }

    // ── tags ──

    /// c-ns-tag-property
    fn scan_tag_property(&mut self) -> Result<Token, ParseError> {
        let start = self.pos;
        // already at '!'
        self.inc(1);

        match self.next() {
            0 | b' ' | b'\t' | b'\n' | b'\r' => {
                // c-non-specific-tag / primary tag handle
                Ok(self.token_at(start, TokenData::Tag(NodeTag::NonSpecific)))
            }
            b'<' => {
                // c-verbatim-tag
                self.inc(1);
                if self.next() == b'!' {
                    self.inc(1);
                    self.skip_ns_uri_chars();
                } else if let Some(len) = self.is_ns_tag_char() {
                    self.inc(len);
                    self.skip_ns_uri_chars();
                } else {
                    return Err(ParseError::UnexpectedCharacter);
                }
                self.try_skip_char(b'>')?;
                Ok(self.token_at(start, TokenData::Tag(NodeTag::Verbatim)))
            }
            b'!' => {
                // c-ns-shorthand-tag / secondary tag handle
                self.inc(1);
                let off = self.pos;
                self.try_skip_ns_tag_chars()?;
                // s-separate
                match self.next() {
                    0 | b' ' | b'\t' | b'\r' | b'\n' => {}
                    b',' | b'[' | b']' | b'{' | b'}' => match self.context.get() {
                        Context::BlockOut | Context::BlockIn => return Err(ParseError::UnexpectedCharacter),
                        Context::FlowIn | Context::FlowKey => {}
                    },
                    _ => return Err(ParseError::UnexpectedCharacter),
                }
                let tag = self.shorthand_to_tag(StringRange { off, end: self.pos });
                Ok(self.token_at(start, TokenData::Tag(tag)))
            }
            _ => {
                // c-ns-shorthand-tag / named tag handle
                let off = self.pos;
                self.try_skip_ns_word_chars()?;
                let handle = StringRange { off, end: self.pos };

                if self.next() == b'!' {
                    self.inc(1);
                    if !self.tag_handles.contains(handle.slice(self.input)) {
                        self.pos = off;
                        return Err(ParseError::UnresolvedTagHandle);
                    }
                    self.try_skip_ns_tag_chars()?;
                    return Ok(self.token_at(start, TokenData::Tag(NodeTag::Unknown)));
                }

                // primary
                self.skip_ns_tag_chars();
                let tag = self.shorthand_to_tag(StringRange { off, end: self.pos });
                Ok(self.token_at(start, TokenData::Tag(tag)))
            }
        }
    }

    fn shorthand_to_tag(&self, shorthand: StringRange) -> NodeTag {
        match shorthand.slice(self.input) {
            b"bool" => NodeTag::Bool,
            b"int" => NodeTag::Int,
            b"float" => NodeTag::Float,
            b"null" => NodeTag::Null,
            b"str" => NodeTag::Str,
            _ => NodeTag::Unknown,
        }
    }

    // ── scan ──

    fn scan(&mut self, opts: ScanOptions) -> Result<(), ParseError> {
        let mut count_indentation = opts.first_scan || opts.additional_parent_indent.is_some();
        // Still in leading whitespace, where a tab taints `tab_after_indent`.
        let mut in_indent_position = count_indentation;
        if in_indent_position {
            self.tab_after_indent = false;
        }
        let mut additional_parent_indent = opts.additional_parent_indent;

        let previous_token_line = self.token.line;

        let flow = matches!(self.context.get(), Context::FlowIn | Context::FlowKey);
        let token: Token = loop {
            let c = self.next();
            let start = self.pos;
            match c {
                0 => {
                    // [1] c-printable excludes U+0000.
                    if !self.is_eof() {
                        return Err(ParseError::UnexpectedCharacter);
                    }
                    break self.token_at(start, TokenData::Eof);
                }
                b'-' => {
                    // [203] c-directives-end is line-starting at column 0.
                    if self.is_at_line_start() && self.line_indent == 0 && self.remain_starts_with(b"---") && self.is_s_white_or_b_char_or_eof_at(3) {
                        self.inc(3);
                        break self.token_at(start, TokenData::DocumentStart);
                    }
                    match self.peek(1) {
                        0 | b'\n' | b'\r' | b' ' | b'\t' => {
                            self.inc(1);
                            if flow {
                                self.token.start = start;
                                return Err(ParseError::UnexpectedToken);
                            }
                            break self.token_at(start, TokenData::SequenceEntry);
                        }
                        b',' | b']' | b'[' | b'}' | b'{' if flow => {
                            self.inc(1);
                            self.token = self.token_at(start, TokenData::SequenceEntry);
                            return Err(ParseError::UnexpectedToken);
                        }
                        _ => {}
                    }
                    break self.scan_plain_scalar(opts)?;
                }
                b'.' => {
                    if self.is_at_line_start() && self.line_indent == 0 && self.remain_starts_with(b"...") && self.is_s_white_or_b_char_or_eof_at(3) {
                        self.inc(3);
                        break self.token_at(start, TokenData::DocumentEnd);
                    }
                    break self.scan_plain_scalar(opts)?;
                }
                b'?' => {
                    match self.peek(1) {
                        0 | b' ' | b'\t' | b'\n' | b'\r' => {
                            self.inc(1);
                            break self.token_at(start, TokenData::MappingKey);
                        }
                        b',' | b']' | b'[' | b'}' | b'{' if flow => {
                            self.inc(1);
                            break self.token_at(start, TokenData::MappingKey);
                        }
                        _ => {}
                    }
                    break self.scan_plain_scalar(opts)?;
                }
                b':' => {
                    match self.peek(1) {
                        0 | b' ' | b'\t' | b'\n' | b'\r' => {
                            self.inc(1);
                            break self.token_at(start, TokenData::MappingValue);
                        }
                        b',' | b']' | b'[' | b'}' | b'{' => {
                            if flow {
                                self.inc(1);
                                break self.token_at(start, TokenData::MappingValue);
                            }
                        }
                        _ => {
                            if self.context.get() == Context::FlowKey {
                                self.inc(1);
                                break self.token_at(start, TokenData::MappingValue);
                            }
                        }
                    }
                    break self.scan_plain_scalar(opts)?;
                }
                b',' => {
                    if flow {
                        self.inc(1);
                        break self.token_at(start, TokenData::CollectEntry);
                    }
                    break self.scan_plain_scalar(opts)?;
                }
                b'[' | b']' | b'{' | b'}' => {
                    self.inc(1);
                    let data = match c {
                        b'[' => TokenData::SequenceStart,
                        b']' => TokenData::SequenceEnd,
                        b'{' => TokenData::MappingStart,
                        _ => TokenData::MappingEnd,
                    };
                    break self.token_at(start, data);
                }
                b'#' => {
                    if !self.is_at_line_start() && !matches!(self.input[start - 1], b' ' | b'\t' | b'\n' | b'\r') {
                        return Err(ParseError::UnexpectedCharacter);
                    }
                    self.inc(1);
                    while !self.is_b_char_or_eof() {
                        if self.next() == 0 {
                            return Err(ParseError::UnexpectedCharacter);
                        }
                        self.inc(1);
                    }
                    continue;
                }
                b'&' | b'*' => {
                    self.inc(1);
                    let off = self.pos;
                    self.try_skip_ns_anchor_chars()?;
                    let name = StringRange { off, end: self.pos };
                    let token = self.token_at(start, if c == b'&' { TokenData::Anchor(name) } else { TokenData::Alias(name) });
                    match self.next() {
                        0 | b' ' | b'\t' | b'\n' | b'\r' => break token,
                        b',' | b']' | b'[' | b'}' | b'{' if flow => break token,
                        _ => {}
                    }
                    return Err(ParseError::UnexpectedCharacter);
                }
                b'!' => break self.scan_tag_property()?,
                b'|' | b'>' => {
                    if !flow {
                        let indicator_indent = self.line_indent;
                        self.inc(1);
                        let mut tok = self.scan_literal_scalar(c == b'>')?;
                        // Token.indent for a block scalar is the indicator's
                        // s-indent, not the auto-detected content indent.
                        tok.indent = indicator_indent;
                        break tok;
                    }
                    self.token.start = start;
                    return Err(ParseError::UnexpectedToken);
                }
                b'\'' => {
                    self.inc(1);
                    break self.scan_single_quoted_scalar()?;
                }
                b'"' => {
                    self.inc(1);
                    break self.scan_double_quoted_scalar()?;
                }
                b'%' => {
                    self.inc(1);
                    break self.token_at(start, TokenData::Directive);
                }
                b'@' | b'`' => {
                    self.inc(1);
                    self.token = self.token_at(start, TokenData::Reserved);
                    return Err(ParseError::UnexpectedToken);
                }
                b'\r' | b'\n' => {
                    if c == b'\r' && self.peek(1) == b'\n' {
                        self.inc(1);
                    }
                    count_indentation = true;
                    in_indent_position = true;
                    additional_parent_indent = None;
                    self.newline();
                    self.inc(1);
                    continue;
                }
                b' ' => {
                    let mut total = 1;
                    self.inc(1);
                    while self.next() == b' ' {
                        self.inc(1);
                        total += 1;
                    }
                    if count_indentation {
                        self.line_indent = total + additional_parent_indent.unwrap_or(0);
                    }
                    count_indentation = false;
                    continue;
                }
                b'\t' => {
                    if count_indentation && additional_parent_indent.is_none() && self.context.get() == Context::BlockIn {
                        return Err(ParseError::TabIndentation);
                    }
                    if in_indent_position {
                        // [63] s-indent is spaces only: record the taint and
                        // drop additional_parent_indent.
                        self.tab_after_indent = true;
                        additional_parent_indent = None;
                    }
                    count_indentation = false;
                    self.inc(1);
                    continue;
                }
                _ => break self.scan_plain_scalar(opts)?,
            }
        };
        self.token = token;

        if flow {
            if let Some(&block_indent) = self.block_indents.last() {
                if !opts.outside_context && self.token.line != previous_token_line && self.token.indent <= block_indent {
                    return Err(ParseError::UnexpectedToken);
                }
            }
        }

        Ok(())
    }

    // ── character predicates / skip helpers ──

    fn is_char(&self, ch: u8) -> bool {
        self.input.get(self.pos) == Some(&ch)
    }

    fn try_skip_char(&mut self, ch: u8) -> Result<(), ParseError> {
        if !self.is_char(ch) {
            return Err(ParseError::UnexpectedCharacter);
        }
        self.inc(1);
        Ok(())
    }

    fn at(&self, f: fn(u8) -> bool) -> bool {
        self.input.get(self.pos).is_some_and(|&c| f(c))
    }

    fn is_ns_char(&self) -> bool {
        self.at(is_ns_char)
    }

    fn skip_ns_chars(&mut self) {
        while self.is_ns_char() {
            self.inc(1);
        }
    }

    fn try_skip_ns_chars(&mut self) -> Result<(), ParseError> {
        if !self.is_ns_char() {
            return Err(ParseError::UnexpectedCharacter);
        }
        self.skip_ns_chars();
        Ok(())
    }

    fn is_ns_tag_char(&self) -> Option<usize> {
        is_ns_tag_char(self.remain())
    }

    fn skip_ns_tag_chars(&mut self) {
        while let Some(len) = self.is_ns_tag_char() {
            self.inc(len);
        }
    }

    fn try_skip_ns_tag_chars(&mut self) -> Result<(), ParseError> {
        let first = self.is_ns_tag_char().ok_or(ParseError::UnexpectedCharacter)?;
        self.inc(first);
        self.skip_ns_tag_chars();
        Ok(())
    }

    fn try_skip_ns_anchor_chars(&mut self) -> Result<(), ParseError> {
        if !self.at(is_ns_anchor_char) {
            return Err(ParseError::UnexpectedCharacter);
        }
        while self.at(is_ns_anchor_char) {
            self.inc(1);
        }
        Ok(())
    }

    /// s-l-comments: positions `pos` on the next newline, or eof.
    fn try_skip_to_new_line(&mut self) -> Result<(), ParseError> {
        let mut whitespace = false;
        if self.is_s_white() {
            whitespace = true;
            self.skip_s_white();
        }
        if self.is_char(b'#') {
            if !whitespace {
                return Err(ParseError::UnexpectedCharacter);
            }
            self.inc(1);
            while !self.is_b_char_or_eof() {
                if self.next() == 0 {
                    return Err(ParseError::UnexpectedCharacter);
                }
                self.inc(1);
            }
        }
        if self.pos < self.input.len() && !self.is_char(b'\n') && !self.is_char(b'\r') {
            return Err(ParseError::UnexpectedCharacter);
        }
        Ok(())
    }

    fn is_s_white_or_b_char_or_eof_at(&self, n: usize) -> bool {
        self.input.get(self.pos + n).is_none_or(|&c| matches!(c, b' ' | b'\t' | b'\n' | b'\r'))
    }

    /// At column 0: the start of input or right after a b-break.
    fn is_at_line_start(&self) -> bool {
        self.pos == self.line_start_pos
    }

    fn is_s_white_or_b_char_at(&self, n: usize) -> bool {
        self.input.get(self.pos + n).is_some_and(|&c| matches!(c, b' ' | b'\t' | b'\n' | b'\r'))
    }

    fn is_any_or_eof_at(&self, values: &[u8], n: usize) -> bool {
        self.input.get(self.pos + n).is_none_or(|c| values.contains(c))
    }

    fn is_eof(&self) -> bool {
        self.pos >= self.input.len()
    }

    fn is_b_char(&self) -> bool {
        self.at(is_b_char)
    }

    fn is_b_char_or_eof(&self) -> bool {
        self.input.get(self.pos).is_none_or(|&c| is_b_char(c))
    }

    fn is_s_white(&self) -> bool {
        self.at(is_s_white)
    }

    fn is_s_white_at(&self, n: usize) -> bool {
        self.input.get(self.pos + n).is_some_and(|&c| is_s_white(c))
    }

    fn skip_s_white(&mut self) {
        while self.is_s_white() {
            self.inc(1);
        }
    }

    fn try_skip_s_white(&mut self) -> Result<(), ParseError> {
        if !self.is_s_white() {
            return Err(ParseError::UnexpectedCharacter);
        }
        self.skip_s_white();
        Ok(())
    }

    fn try_skip_ns_dec_digits(&mut self) -> Result<(), ParseError> {
        if !self.at(is_ns_dec_digit) {
            return Err(ParseError::UnexpectedCharacter);
        }
        while self.at(is_ns_dec_digit) {
            self.inc(1);
        }
        Ok(())
    }

    fn try_skip_ns_word_chars(&mut self) -> Result<(), ParseError> {
        if !self.at(is_ns_word_char) {
            return Err(ParseError::UnexpectedCharacter);
        }
        while self.at(is_ns_word_char) {
            self.inc(1);
        }
        Ok(())
    }

    fn skip_ns_uri_chars(&mut self) {
        while is_ns_uri_char(self.remain()) {
            self.inc(1);
        }
    }
}

/// A collection's entries, to fill its node with.
enum Coll {
    Arr(Vec<Expr>),
    Obj(Vec<Prop>),
}

struct LiteralScalarCtx {
    chomp: Chomp,
    leading_newlines: usize,
    text: Vec<u8>,
    start: Pos,
    content_indent: Indent,
    max_leading_indent: Indent,
    line: Line,
    folded: bool,
    explicit_indent: bool,
    /// Folded: was the previous content line more-indented?
    prev_more_indented: bool,
    /// Folded: is the line currently being appended more-indented?
    cur_more_indented: bool,
}

impl LiteralScalarCtx {
    fn done(mut self) -> Token {
        // [165] b-chomped-last(CLIP|KEEP) ::= b-as-line-feed | <end-of-input>
        if !self.text.is_empty() && self.leading_newlines == 0 {
            self.leading_newlines = 1;
        }
        match self.chomp {
            Chomp::Keep => self.text.extend(std::iter::repeat_n(b'\n', self.leading_newlines)),
            Chomp::Clip => {
                if !self.text.is_empty() {
                    self.text.push(b'\n');
                }
            }
            Chomp::Strip => {}
        }
        Token {
            start: self.start,
            indent: self.content_indent,
            line: self.line,
            data: TokenData::Scalar(TokenScalar { data: NodeScalar::String(YamlString::List(self.text)), style: ScalarStyle::Block }),
        }
    }

    fn append(&mut self, c: u8) -> Result<(), ParseError> {
        if self.text.is_empty() {
            if !self.explicit_indent && self.content_indent < self.max_leading_indent {
                return Err(ParseError::UnexpectedCharacter);
            }
            self.text.extend(std::iter::repeat_n(b'\n', self.leading_newlines));
            self.text.push(c);
            self.leading_newlines = 0;
            self.prev_more_indented = self.cur_more_indented;
            return Ok(());
        }
        if self.leading_newlines == 0 {
            self.text.push(c);
            return Ok(());
        }
        // First content of a new line after one or more line breaks.
        if self.folded && !self.prev_more_indented && !self.cur_more_indented {
            if self.leading_newlines == 1 {
                self.text.push(b' ');
            } else {
                self.text.extend(std::iter::repeat_n(b'\n', self.leading_newlines - 1));
            }
        } else {
            self.text.extend(std::iter::repeat_n(b'\n', self.leading_newlines));
        }
        self.text.push(c);
        self.leading_newlines = 0;
        self.prev_more_indented = self.cur_more_indented;
        Ok(())
    }
}
