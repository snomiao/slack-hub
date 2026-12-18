//! `new Date(string)` as bun reads a string. bun's JavaScriptCore parses
//! dates with V8's DateParser (Source/JavaScriptCore/runtime/JSDateMath-v8.cpp
//! in oven-sh/WebKit, which bun turns on with `useV8DateParser`, so bun and
//! Node.js agree): the ES5 ISO forms first, then the legacy grammar of
//! Safari and V8 (`Dec 25 2026 10:00`, `12/25/2026`, `2026/12/25 10:00 PM`,
//! `25 Dec 2026 10:00 +0900`, a weekday, a parenthesised comment, …). This is
//! a port of that file, function by function; tests/parity/post-at.json holds
//! bun's answers for a corpus of `--at` values, which `cargo test` checks.
//!
//! [`parse`] gives the time as V8 composes it and whether it is a local time;
//! the caller subtracts the local zone's offset as JavaScriptCore does
//! (`crate::tz::offset_from_local`) and clips the result ([`time_clip`]).

/// V8's kNone: a missing value.
const NONE: i32 = i32::MAX;
/// kMaxSignificantDigits: digits past these are read but ignored.
const MAX_SIGNIFICANT_DIGITS: i32 = 9;

/// `Between(x, lo, hi)`, with V8's unsigned arithmetic.
fn between(x: i32, lo: i32, hi: i32) -> bool {
    (x.wrapping_sub(lo) as u32) <= (hi.wrapping_sub(lo) as u32)
}

/// WTF's isASCIIWhitespace (no `\v`).
fn is_ascii_whitespace(c: u32) -> bool {
    matches!(c, 0x20 | 0x0A | 0x09 | 0x0D | 0x0C)
}

/// The InputReader: one byte at a time, 0 past the end (and at a NUL).
struct Reader<'a> {
    buf: &'a [u8],
    index: usize,
    ch: u32,
}

impl<'a> Reader<'a> {
    fn new(buf: &'a [u8]) -> Self {
        let mut r = Reader { buf, index: 0, ch: 0 };
        r.next();
        r
    }
    fn position(&self) -> usize {
        self.index
    }
    fn next(&mut self) {
        self.ch = self.buf.get(self.index).map_or(0, |&b| u32::from(b));
        self.index += 1;
    }
    fn read_unsigned_numeral(&mut self) -> i32 {
        let (mut n, mut i) = (0i32, 0);
        while self.ch == u32::from(b'0') {
            self.next();
        }
        while self.is_digit() {
            if i < MAX_SIGNIFICANT_DIGITS {
                n = n * 10 + (self.ch - u32::from(b'0')) as i32;
            }
            i += 1;
            self.next();
        }
        n
    }
    fn read_word(&mut self, prefix: &mut [u32; 3]) -> i32 {
        let mut len = 0;
        while self.is_alpha_or_above() && !self.is_white_space_char() {
            if len < 3 {
                prefix[len] = self.ch | 0x20;
            }
            self.next();
            len += 1;
        }
        for p in prefix.iter_mut().skip(len) {
            *p = 0;
        }
        len as i32
    }
    fn skip(&mut self, c: u8) -> bool {
        if self.ch == u32::from(c) {
            self.next();
            return true;
        }
        false
    }
    fn skip_white_space(&mut self) -> bool {
        if is_ascii_whitespace(self.ch) || self.ch == 0x0A || self.ch == 0x0D {
            self.next();
            return true;
        }
        false
    }
    fn skip_parentheses(&mut self) -> bool {
        if self.ch != u32::from(b'(') {
            return false;
        }
        let mut balance = 0;
        loop {
            if self.ch == u32::from(b')') {
                balance -= 1;
            } else if self.ch == u32::from(b'(') {
                balance += 1;
            }
            self.next();
            if !(balance > 0 && self.ch != 0) {
                break;
            }
        }
        true
    }
    fn is_end(&self) -> bool {
        self.ch == 0
    }
    fn is_digit(&self) -> bool {
        (u32::from(b'0')..=u32::from(b'9')).contains(&self.ch)
    }
    fn is_alpha_or_above(&self) -> bool {
        self.ch >= u32::from(b'A')
    }
    fn is_white_space_char(&self) -> bool {
        is_ascii_whitespace(self.ch)
    }
}

// KeywordType.
const INVALID: i32 = 0;
const MONTH_NAME: i32 = 1;
const TIME_ZONE_NAME: i32 = 2;
const TIME_SEPARATOR: i32 = 3;
const AM_PM: i32 = 4;

// DateToken's tags; keywords are their KeywordType (>= 0).
const INVALID_TAG: i32 = -6;
const UNKNOWN_TAG: i32 = -5;
const WHITE_SPACE_TAG: i32 = -4;
const NUMBER_TAG: i32 = -3;
const SYMBOL_TAG: i32 = -2;
const END_OF_INPUT_TAG: i32 = -1;

#[derive(Clone, Copy, Debug)]
struct Token {
    tag: i32,
    length: i32,
    value: i32,
}

impl Token {
    fn invalid() -> Self {
        Token { tag: INVALID_TAG, length: 0, value: -1 }
    }
    fn is_invalid(&self) -> bool {
        self.tag == INVALID_TAG
    }
    fn is_number(&self) -> bool {
        self.tag == NUMBER_TAG
    }
    fn is_symbol(&self) -> bool {
        self.tag == SYMBOL_TAG
    }
    fn is_white_space(&self) -> bool {
        self.tag == WHITE_SPACE_TAG
    }
    fn is_end_of_input(&self) -> bool {
        self.tag == END_OF_INPUT_TAG
    }
    fn is_keyword(&self) -> bool {
        self.tag >= 0
    }
    fn is_symbol_of(&self, c: u8) -> bool {
        self.is_symbol() && self.value == i32::from(c)
    }
    fn is_keyword_type(&self, t: i32) -> bool {
        self.tag == t
    }
    fn is_fixed_length_number(&self, length: i32) -> bool {
        self.is_number() && self.length == length
    }
    fn is_ascii_sign(&self) -> bool {
        self.tag == SYMBOL_TAG && (self.value == i32::from(b'-') || self.value == i32::from(b'+'))
    }
    fn ascii_sign(&self) -> i32 {
        44 - self.value
    }
    fn is_keyword_z(&self) -> bool {
        self.is_keyword_type(TIME_ZONE_NAME) && self.length == 1 && self.value == 0
    }
}

/// KeywordTable: a three-letter prefix, its type and value.
const KEYWORDS: [([u8; 3], i32, i32); 28] = [
    (*b"jan", MONTH_NAME, 1),
    (*b"feb", MONTH_NAME, 2),
    (*b"mar", MONTH_NAME, 3),
    (*b"apr", MONTH_NAME, 4),
    (*b"may", MONTH_NAME, 5),
    (*b"jun", MONTH_NAME, 6),
    (*b"jul", MONTH_NAME, 7),
    (*b"aug", MONTH_NAME, 8),
    (*b"sep", MONTH_NAME, 9),
    (*b"oct", MONTH_NAME, 10),
    (*b"nov", MONTH_NAME, 11),
    (*b"dec", MONTH_NAME, 12),
    (*b"am\0", AM_PM, 0),
    (*b"pm\0", AM_PM, 12),
    (*b"ut\0", TIME_ZONE_NAME, 0),
    (*b"utc", TIME_ZONE_NAME, 0),
    (*b"z\0\0", TIME_ZONE_NAME, 0),
    (*b"gmt", TIME_ZONE_NAME, 0),
    (*b"cdt", TIME_ZONE_NAME, -5),
    (*b"cst", TIME_ZONE_NAME, -6),
    (*b"edt", TIME_ZONE_NAME, -4),
    (*b"est", TIME_ZONE_NAME, -5),
    (*b"mdt", TIME_ZONE_NAME, -6),
    (*b"mst", TIME_ZONE_NAME, -7),
    (*b"pdt", TIME_ZONE_NAME, -7),
    (*b"pst", TIME_ZONE_NAME, -8),
    (*b"t\0\0", TIME_SEPARATOR, 0),
    (*b"\0\0\0", INVALID, 0),
];

/// KeywordTable::Lookup: the type and value of a word; a word longer than
/// its keyword is one only for a month name.
fn lookup(pre: &[u32; 3], len: i32) -> (i32, i32) {
    for (word, kind, value) in KEYWORDS {
        if kind == INVALID {
            return (kind, value);
        }
        if pre.iter().zip(word).all(|(p, w)| *p == u32::from(w)) && (len <= 3 || kind == MONTH_NAME) {
            return (kind, value);
        }
    }
    (INVALID, 0)
}

/// DateStringTokenizer.
struct Tokenizer<'a> {
    input: Reader<'a>,
    next: Token,
}

impl<'a> Tokenizer<'a> {
    fn new(mut input: Reader<'a>) -> Self {
        let next = scan(&mut input);
        Tokenizer { input, next }
    }
    fn next(&mut self) -> Token {
        let result = self.next;
        self.next = scan(&mut self.input);
        result
    }
    fn peek(&self) -> Token {
        self.next
    }
    fn skip_symbol(&mut self, c: u8) -> bool {
        if self.next.is_symbol_of(c) {
            self.next = scan(&mut self.input);
            return true;
        }
        false
    }
}

fn scan(input: &mut Reader) -> Token {
    let pre_pos = input.position();
    if input.is_end() {
        return Token { tag: END_OF_INPUT_TAG, length: 0, value: -1 };
    }
    if input.is_digit() {
        let n = input.read_unsigned_numeral();
        let length = (input.position() - pre_pos) as i32;
        return Token { tag: NUMBER_TAG, length, value: n };
    }
    for c in [b':', b'-', b'+', b'.', b')'] {
        if input.skip(c) {
            return Token { tag: SYMBOL_TAG, length: 1, value: i32::from(c) };
        }
    }
    if input.is_alpha_or_above() && !input.is_white_space_char() {
        let mut buffer = [0u32; 3];
        let length = input.read_word(&mut buffer);
        let (kind, value) = lookup(&buffer, length);
        return Token { tag: kind, length, value };
    }
    if input.skip_white_space() {
        return Token { tag: WHITE_SPACE_TAG, length: (input.position() - pre_pos) as i32, value: -1 };
    }
    if input.skip_parentheses() {
        return Token { tag: UNKNOWN_TAG, length: 1, value: -1 };
    }
    input.next();
    Token { tag: UNKNOWN_TAG, length: 1, value: -1 }
}

/// ReadMilliseconds: the first three significant digits of the numeral.
fn read_milliseconds(token: Token) -> i32 {
    let mut number = token.value;
    let mut length = token.length;
    if length < 3 {
        if length == 1 {
            number *= 100;
        } else if length == 2 {
            number *= 10;
        }
    } else if length > 3 {
        length = length.min(MAX_SIGNIFICANT_DIGITS);
        let mut factor = 1;
        loop {
            factor *= 10;
            length -= 1;
            if length <= 3 {
                break;
            }
        }
        number /= factor;
    }
    number
}

#[derive(Default)]
struct Output {
    year: f64,
    month: f64,
    day: f64,
    hour: f64,
    minute: f64,
    second: f64,
    millisecond: f64,
    /// Seconds east of UTC; NaN when the string names no zone.
    utc_offset: f64,
}

struct TimeZoneComposer {
    sign: i32,
    hour: i32,
    minute: i32,
}

impl TimeZoneComposer {
    fn set(&mut self, offset_in_hours: i32) {
        self.sign = if offset_in_hours < 0 { -1 } else { 1 };
        self.hour = offset_in_hours * self.sign;
        self.minute = 0;
    }
    fn set_sign(&mut self, sign: i32) {
        self.sign = if sign < 0 { -1 } else { 1 };
    }
    fn is_expecting(&self, n: i32) -> bool {
        self.hour != NONE && self.minute == NONE && is_minute(n)
    }
    fn is_utc(&self) -> bool {
        self.hour == 0 && self.minute == 0
    }
    fn is_empty(&self) -> bool {
        self.hour == NONE
    }
    fn write(&mut self, out: &mut Output) -> bool {
        if self.sign != NONE {
            if self.hour == NONE {
                self.hour = 0;
            }
            if self.minute == NONE {
                self.minute = 0;
            }
            let total = (self.hour as u32).wrapping_mul(3600).wrapping_add((self.minute as u32).wrapping_mul(60));
            if total > i32::MAX as u32 {
                return false;
            }
            let total = total as i32;
            out.utc_offset = f64::from(if self.sign < 0 { -total } else { total });
        } else {
            out.utc_offset = f64::NAN;
        }
        true
    }
}

fn is_minute(x: i32) -> bool {
    between(x, 0, 59)
}
fn is_hour(x: i32) -> bool {
    between(x, 0, 23)
}
fn is_second(x: i32) -> bool {
    between(x, 0, 59)
}
fn is_month(x: i32) -> bool {
    between(x, 1, 12)
}
fn is_day(x: i32) -> bool {
    between(x, 1, 31)
}

struct TimeComposer {
    comp: [i32; 4],
    index: usize,
    hour_offset: i32,
}

impl TimeComposer {
    fn is_empty(&self) -> bool {
        self.index == 0
    }
    fn is_expecting(&self, n: i32) -> bool {
        (self.index == 1 && is_minute(n)) || (self.index == 2 && is_second(n)) || (self.index == 3 && between(n, 0, 999))
    }
    fn add(&mut self, n: i32) -> bool {
        if self.index < 4 {
            self.comp[self.index] = n;
            self.index += 1;
            true
        } else {
            false
        }
    }
    fn add_final(&mut self, n: i32) -> bool {
        if !self.add(n) {
            return false;
        }
        while self.index < 4 {
            self.comp[self.index] = 0;
            self.index += 1;
        }
        true
    }
    fn write(&mut self, out: &mut Output) -> bool {
        while self.index < 4 {
            self.comp[self.index] = 0;
            self.index += 1;
        }
        let [mut hour, minute, second, millisecond] = self.comp;
        if self.hour_offset != NONE {
            if !between(hour, 0, 12) {
                return false;
            }
            hour %= 12;
            hour += self.hour_offset;
        }
        if (!is_hour(hour) || !is_minute(minute) || !is_second(second) || !between(millisecond, 0, 999)) && (hour != 24 || minute != 0 || second != 0 || millisecond != 0) {
            return false;
        }
        out.hour = f64::from(hour);
        out.minute = f64::from(minute);
        out.second = f64::from(second);
        out.millisecond = f64::from(millisecond);
        true
    }
}

struct DayComposer {
    comp: [i32; 3],
    index: usize,
    named_month: i32,
    is_iso_date: bool,
}

impl DayComposer {
    fn is_empty(&self) -> bool {
        self.index == 0
    }
    fn add(&mut self, n: i32) -> bool {
        if self.index < 3 {
            self.comp[self.index] = n;
            self.index += 1;
            true
        } else {
            false
        }
    }
    fn write(&mut self, out: &mut Output) -> bool {
        if self.index < 1 {
            return false;
        }
        // Day and month default to 1; so does a missing year, which is
        // then 2001 (V8's KJS-compatible default, as Node.js gives it).
        while self.index < 3 {
            self.comp[self.index] = 1;
            self.index += 1;
        }
        let c = self.comp;
        let (mut year, month, day);
        if self.named_month == NONE {
            if self.is_iso_date || (self.index == 3 && !is_day(c[0])) {
                (year, month, day) = (c[0], c[1], c[2]);
            } else {
                (year, month, day) = (c[2], c[0], c[1]);
            }
        } else {
            month = self.named_month;
            if !is_day(c[0]) {
                (year, day) = (c[0], c[1]);
            } else {
                (day, year) = (c[0], c[1]);
            }
        }
        if !self.is_iso_date {
            if between(year, 0, 49) {
                year += 2000;
            } else if between(year, 50, 99) {
                year += 1900;
            }
        }
        if !is_month(month) || !is_day(day) {
            return false;
        }
        out.year = f64::from(year);
        out.month = f64::from(month - 1);
        out.day = f64::from(day);
        true
    }
}

/// ParseES5DateTime: as far as the string is an ES5 date-time string; the
/// token to go on with in the legacy grammar, EndOfInput when it was all
/// read, Invalid when it cannot be a date.
fn parse_es5(scanner: &mut Tokenizer, day: &mut DayComposer, time: &mut TimeComposer, tz: &mut TimeZoneComposer) -> Token {
    if scanner.peek().is_ascii_sign() {
        let sign_token = scanner.next();
        if !scanner.peek().is_fixed_length_number(6) {
            return sign_token;
        }
        let sign = sign_token.ascii_sign();
        let year = scanner.next().value;
        if sign < 0 && year == 0 {
            return sign_token;
        }
        day.add(sign * year);
    } else if scanner.peek().is_fixed_length_number(4) {
        day.add(scanner.next().value);
    } else {
        return scanner.next();
    }
    if scanner.skip_symbol(b'-') {
        if !scanner.peek().is_fixed_length_number(2) || !is_month(scanner.peek().value) {
            return scanner.next();
        }
        day.add(scanner.next().value);
        if scanner.skip_symbol(b'-') {
            if !scanner.peek().is_fixed_length_number(2) || !is_day(scanner.peek().value) {
                return scanner.next();
            }
            day.add(scanner.next().value);
        }
    }
    if !scanner.peek().is_keyword_type(TIME_SEPARATOR) {
        if !scanner.peek().is_end_of_input() {
            return scanner.next();
        }
    } else {
        scanner.next();
        if !scanner.peek().is_fixed_length_number(2) || !between(scanner.peek().value, 0, 24) {
            return Token::invalid();
        }
        let hour_is_24 = scanner.peek().value == 24;
        time.add(scanner.next().value);
        if !scanner.skip_symbol(b':') {
            return Token::invalid();
        }
        if !scanner.peek().is_fixed_length_number(2) || !is_minute(scanner.peek().value) || (hour_is_24 && scanner.peek().value > 0) {
            return Token::invalid();
        }
        time.add(scanner.next().value);
        if scanner.skip_symbol(b':') {
            if !scanner.peek().is_fixed_length_number(2) || !is_second(scanner.peek().value) || (hour_is_24 && scanner.peek().value > 0) {
                return Token::invalid();
            }
            time.add(scanner.next().value);
            if scanner.skip_symbol(b'.') {
                if !scanner.peek().is_number() || (hour_is_24 && scanner.peek().value > 0) {
                    return Token::invalid();
                }
                time.add(read_milliseconds(scanner.next()));
            }
        }
        if scanner.peek().is_keyword_z() {
            scanner.next();
            tz.set(0);
        } else if scanner.peek().is_symbol_of(b'+') || scanner.peek().is_symbol_of(b'-') {
            tz.set_sign(if scanner.next().value == i32::from(b'+') { 1 } else { -1 });
            if scanner.peek().is_fixed_length_number(4) {
                let hourmin = scanner.next().value;
                let (hour, min) = (hourmin / 100, hourmin % 100);
                if !is_hour(hour) || !is_minute(min) {
                    return Token::invalid();
                }
                tz.hour = hour;
                tz.minute = min;
            } else {
                if !scanner.peek().is_fixed_length_number(2) || !is_hour(scanner.peek().value) {
                    return Token::invalid();
                }
                tz.hour = scanner.next().value;
                if !scanner.skip_symbol(b':') {
                    return Token::invalid();
                }
                if !scanner.peek().is_fixed_length_number(2) || !is_minute(scanner.peek().value) {
                    return Token::invalid();
                }
                tz.minute = scanner.next().value;
            }
        }
        if !scanner.peek().is_end_of_input() {
            return Token::invalid();
        }
    }
    // A date alone is UTC; a date and time without an offset is local.
    if tz.is_empty() && time.is_empty() {
        tz.set(0);
    }
    day.is_iso_date = true;
    Token { tag: END_OF_INPUT_TAG, length: 0, value: -1 }
}

/// DateParser::Parse.
fn parse_fields(bytes: &[u8]) -> Option<Output> {
    let mut scanner = Tokenizer::new(Reader::new(bytes));
    let mut tz = TimeZoneComposer { sign: NONE, hour: NONE, minute: NONE };
    let mut time = TimeComposer { comp: [0; 4], index: 0, hour_offset: NONE };
    let mut day = DayComposer { comp: [0; 3], index: 0, named_month: NONE, is_iso_date: false };

    let next_unhandled = parse_es5(&mut scanner, &mut day, &mut time, &mut tz);
    if next_unhandled.is_invalid() {
        return None;
    }
    let mut has_read_number = !day.is_empty();
    let mut token = next_unhandled;
    while !token.is_end_of_input() {
        if token.is_number() {
            has_read_number = true;
            let n = token.value;
            if scanner.skip_symbol(b':') {
                if scanner.skip_symbol(b':') {
                    // n + "::"
                    if !time.is_empty() {
                        return None;
                    }
                    time.add(n);
                    time.add(0);
                } else {
                    // n + ":"
                    if !time.add(n) {
                        return None;
                    }
                    if scanner.peek().is_symbol_of(b'.') {
                        scanner.next();
                    }
                }
            } else if scanner.skip_symbol(b'.') && time.is_expecting(n) {
                time.add(n);
                if !scanner.peek().is_number() {
                    return None;
                }
                let ms = read_milliseconds(scanner.next());
                if ms < 0 {
                    return None;
                }
                time.add_final(ms);
            } else if tz.is_expecting(n) {
                tz.minute = n;
            } else if time.is_expecting(n) {
                time.add_final(n);
                // The time ends at the end, a space, "Z", "+" or "-".
                let peek = scanner.peek();
                if !peek.is_end_of_input() && !peek.is_white_space() && !peek.is_keyword_z() && !peek.is_ascii_sign() {
                    return None;
                }
            } else {
                if !day.add(n) {
                    return None;
                }
                scanner.skip_symbol(b'-');
            }
        } else if token.is_keyword() {
            let (kind, value) = (token.tag, token.value);
            if kind == AM_PM && !time.is_empty() {
                time.hour_offset = value;
            } else if kind == MONTH_NAME {
                day.named_month = value;
                scanner.skip_symbol(b'-');
            } else if kind == TIME_ZONE_NAME && has_read_number {
                tz.set(value);
            } else {
                // A word is garbage once a number has been read, and the
                // first number has to stand apart from garbage before it.
                if has_read_number || scanner.peek().is_number() {
                    return None;
                }
            }
        } else if token.is_ascii_sign() && (tz.is_utc() || !time.is_empty()) {
            // A UTC offset, after UTC or a time.
            tz.set_sign(token.ascii_sign());
            let (mut n, mut length) = (0, 0);
            if scanner.peek().is_number() {
                let t = scanner.next();
                length = t.length;
                n = t.value;
            }
            has_read_number = true;
            if scanner.peek().is_symbol_of(b':') {
                tz.hour = n;
                tz.minute = NONE;
            } else if length == 2 || length == 1 {
                tz.hour = n;
                tz.minute = 0;
            } else if length == 4 || length == 3 {
                tz.hour = n / 100;
                tz.minute = n % 100;
            } else {
                return None;
            }
        } else if (token.is_ascii_sign() || token.is_symbol_of(b')')) && has_read_number {
            return None;
        }
        token = scanner.next();
    }
    let mut out = Output::default();
    (day.write(&mut out) && time.write(&mut out) && tz.write(&mut out)).then_some(out)
}

const MS_PER_DAY: f64 = 86_400_000.0;
/// kMaxTimeInMs: the largest time a Date holds.
const MAX_TIME_MS: f64 = 8.64e15;
/// kMaxTimeBeforeUTCInMs.
const MAX_TIME_BEFORE_UTC_MS: f64 = MAX_TIME_MS + MS_PER_DAY * 30.0;

/// DoubleToInteger.
fn to_integer(x: f64) -> f64 {
    if x.is_nan() || x == 0.0 {
        return 0.0;
    }
    if !x.is_finite() {
        return x;
    }
    x.trunc() + 0.0
}

/// TimeClip: `None` for an Invalid Date.
pub fn time_clip(time: f64) -> Option<f64> {
    (-MAX_TIME_MS..=MAX_TIME_MS).contains(&time).then(|| to_integer(time))
}

/// MakeDay.
fn make_day(year: f64, month: f64, date: f64) -> f64 {
    if !((-1_000_000.0..=1_000_000.0).contains(&year) && (-10_000_000.0..=10_000_000.0).contains(&month) && date.is_finite()) {
        return f64::NAN;
    }
    let (mut y, mut m) = (year as i64, month as i64);
    y += m / 12;
    m %= 12;
    if m < 0 {
        m += 12;
        y -= 1;
    }
    const DELTA: i64 = 399_999;
    let days = |y: i64| 365 * (y + DELTA) + (y + DELTA) / 4 - (y + DELTA) / 100 + (y + DELTA) / 400;
    let leap = !((y % 4 != 0) || (y % 100 == 0 && y % 400 != 0));
    const COMMON: [i64; 12] = [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334];
    const LEAP: [i64; 12] = [0, 31, 60, 91, 121, 152, 182, 213, 244, 274, 305, 335];
    let day_from_year = days(y) - days(1970) + if leap { LEAP } else { COMMON }[m as usize];
    (day_from_year - 1) as f64 + to_integer(date)
}

/// What `new Date(s)` composes before the local zone is applied: the time
/// in ms and whether it is a local time (no zone in the string). `None` for
/// an Invalid Date.
pub fn parse(s: &str) -> Option<(f64, bool)> {
    let bytes = js_whitespace(s);
    let out = parse_fields(bytes.as_bytes())?;
    let day = make_day(out.year, out.month, out.day);
    let time = out.hour * 3_600_000.0 + out.minute * 60_000.0 + out.second * 1000.0 + out.millisecond;
    let date = if day.is_finite() && time.is_finite() { time + day * MS_PER_DAY } else { f64::NAN };
    if out.utc_offset.is_nan() {
        // ParseDateTimeString: a local time far past the range is NaN.
        return (-MAX_TIME_BEFORE_UTC_MS..=MAX_TIME_BEFORE_UTC_MS).contains(&date).then_some((date, true));
    }
    let date = date - out.utc_offset * 1000.0;
    (!date.is_nan()).then_some((date, false))
}

/// DateCache::parseDate's first step: a string with a code point past
/// U+00FF has every ECMAScript WhiteSpace as a space, one of Latin-1 only
/// its no-break spaces. The parser then reads its UTF-8 bytes.
fn js_whitespace(s: &str) -> std::borrow::Cow<'_, str> {
    if s.is_ascii() {
        return s.into();
    }
    let wide = s.chars().any(|c| u32::from(c) > 0xFF);
    let white = |c: char| matches!(c, '\u{9}' | '\u{B}' | '\u{C}' | ' ' | '\u{A0}' | '\u{FEFF}' | '\u{1680}' | '\u{2000}'..='\u{200A}' | '\u{202F}' | '\u{205F}' | '\u{3000}');
    s.chars().map(|c| if (wide && white(c)) || c == '\u{A0}' { ' ' } else { c }).collect::<String>().into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utc(s: &str) -> Option<f64> {
        let (ms, local) = parse(s)?;
        assert!(!local, "{s} is local");
        time_clip(ms)
    }
    fn local(s: &str) -> Option<f64> {
        let (ms, local) = parse(s)?;
        assert!(local, "{s} is not local");
        Some(ms)
    }
    fn iso(t: &str) -> f64 {
        t.parse::<jiff::Timestamp>().unwrap().as_millisecond() as f64
    }

    #[test]
    fn es5_forms() {
        assert_eq!(utc("2026-12-25"), Some(iso("2026-12-25T00:00:00Z")));
        assert_eq!(utc("2026-12"), Some(iso("2026-12-01T00:00:00Z")));
        assert_eq!(utc("2026"), Some(iso("2026-01-01T00:00:00Z")));
        assert_eq!(utc("2026-12-25T10:00:00.123456Z"), Some(iso("2026-12-25T10:00:00.123Z")));
        assert_eq!(utc("2026-12-25T10:00+0900"), Some(iso("2026-12-25T01:00:00Z")));
        assert_eq!(utc("+002026-12-25"), Some(iso("2026-12-25T00:00:00Z")));
        assert_eq!(local("2026-12-25T10:00"), Some(iso("2026-12-25T10:00:00Z")));
        assert_eq!(local("2026-12-25T24:00"), Some(iso("2026-12-26T00:00:00Z")));
        // -000000 is no ES5 year, and V8 has read it already: the legacy
        // grammar goes on with `-01-01`, month 1, day 1, year 1 (2001).
        assert_eq!(local("-000000-01-01"), Some(iso("2001-01-01T00:00:00Z")));
        for bad in ["2026-12-25T10", "2026-12-25T10:00+09", "2026-12-25T24:00:01", "2026-12-25T10:00:00.Z", "26-12-25", "10:00", "1e3", "Dez 25 2026"] {
            assert_eq!(parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn legacy_forms() {
        assert_eq!(local("Dec 25 2026 10:00"), Some(iso("2026-12-25T10:00:00Z")));
        assert_eq!(local("DecT25 10:00"), Some(iso("2001-12-25T10:00:00Z")));
        assert_eq!(local("2026/12/25 10:00"), Some(iso("2026-12-25T10:00:00Z")));
        assert_eq!(local("12/25/2026 10:00 PM"), Some(iso("2026-12-25T22:00:00Z")));
        assert_eq!(local("12/25/26"), Some(iso("2026-12-25T00:00:00Z")));
        assert_eq!(local("Dec 25, 2026 12:00 AM"), Some(iso("2026-12-25T00:00:00Z")));
        assert_eq!(utc("Thu, 25 Dec 2026 10:00:00 GMT"), Some(iso("2026-12-25T10:00:00Z")));
        assert_eq!(utc("Dec 25 2026 10:00 EST"), Some(iso("2026-12-25T15:00:00Z")));
        assert_eq!(utc("Dec 25 2026 10:00 GMT+05:30"), Some(iso("2026-12-25T04:30:00Z")));
        assert_eq!(utc("Fri Dec 25 2026 10:00:00 GMT+0900 (Japan Standard Time)"), Some(iso("2026-12-25T01:00:00Z")));
        assert_eq!(local("Dec 25 99"), Some(iso("1999-12-25T00:00:00Z")));
        assert_eq!(local("Feb 30 2026"), Some(iso("2026-03-02T00:00:00Z")));
        for bad in ["Dec 25, 2026 13:00 PM", "Dec 32 2026", "Dec 25 2026 10:00 JST", "Dec 25 2026 T10:00", "2026年12月25日", "13/1/2026", "tomorrow", ""] {
            assert_eq!(parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn whitespace_as_javascriptcore_folds_it() {
        assert_eq!(js_whitespace("Dec\u{A0}25"), "Dec 25");
        assert_eq!(js_whitespace("Dec\u{3000}25"), "Dec 25");
        // Latin-1 only: the ideographic space is not there to widen the string.
        assert_eq!(js_whitespace("D\u{E9}c\u{B}25"), "D\u{E9}c\u{B}25");
        assert_eq!(js_whitespace("\u{3000}Dec\u{B}25"), " Dec 25");
    }
}
