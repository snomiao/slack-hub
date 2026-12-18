//! `new RegExp(pattern, flags)` for a pattern a user typed (`slack stream
//! --grep`, `slack watch --filter`), with flags "" or "i" and never `u`, as
//! JavaScriptCore reads and runs it.
//!
//! regress (rs/src/jsre.rs) runs ECMAScript patterns, but not quite as
//! JavaScriptCore does without the `u` flag: it reads some Annex B forms
//! otherwise (`\u{41}` is a code point there, `u` repeated 41 times here),
//! folds case with its own tables (Unicode simple case folding in a class,
//! where `ſ` meets `s`), and words its errors its own way. So the pattern is
//! read here, by the grammar JavaScriptCore takes (Annex B, the named groups,
//! the `(?ims-ims:…)` modifiers), and written again for regress in forms it
//! cannot read otherwise: every literal a `\uXXXX`, every class spelled out,
//! groups unnamed, backreferences by number. A pattern JavaScriptCore
//! refuses is refused here with its message.
//!
//! Case-insensitive matching (`-i`, `(?i:…)`) follows the groups of code
//! units bun's own RegExp matches for one another (rs/src/icase.rs, recorded
//! from it by rs/icase.gen.mjs): its table, not the specification's
//! toUpperCase, which in bun 1.4 knows Unicode 17 where the RegExp does not.
//! With `i` on the whole pattern, the text is matched with each code unit
//! replaced by the smallest of its group, and each literal and class written
//! for those units, so that backreferences compare as JavaScriptCore does.
//! Where modifiers turn `i` on or off inside the pattern, a literal is
//! written as the class of its group instead; a backreference inside such an
//! `(?i:…)` then compares its text exactly (JavaScriptCore: by group).

use crate::icase;
use crate::jsre::Re;
use std::collections::HashMap;
use std::sync::OnceLock;

/// A compiled `--grep`.
pub struct Grep {
    re: Re,
    /// Match against the text's code units each replaced by its group's.
    canon: bool,
}

impl Grep {
    /// `new RegExp(source, icase ? "i" : "")`; `Err` with the message
    /// JavaScriptCore throws (`Invalid regular expression: missing )`).
    pub fn new(source: &str, icase: bool) -> Result<Grep, String> {
        let (written, canon) = translate(source, icase).map_err(|m| format!("Invalid regular expression: {m}"))?;
        let re = Re::new(&written, "").map_err(|m| format!("Invalid regular expression: {m}"))?;
        Ok(Grep { re, canon })
    }

    /// `re.test(text)`.
    pub fn test(&self, text: &str) -> bool {
        let mut units: Vec<u16> = text.encode_utf16().collect();
        if self.canon {
            let table = least();
            for u in &mut units {
                *u = table[*u as usize];
            }
        }
        self.re.exec(&units, 0).is_some()
    }
}

/// Each code unit's group's smallest unit.
fn least() -> &'static [u16] {
    static T: OnceLock<Vec<u16>> = OnceLock::new();
    T.get_or_init(|| {
        let mut t: Vec<u16> = (0..=0xffffu16).collect();
        for &(u, l) in icase::GROUP.iter() {
            t[u as usize] = l;
        }
        t
    })
}

/// The members of each group of more than one unit, by its smallest unit.
fn members() -> &'static HashMap<u16, Vec<u16>> {
    static M: OnceLock<HashMap<u16, Vec<u16>>> = OnceLock::new();
    M.get_or_init(|| {
        let mut m: HashMap<u16, Vec<u16>> = HashMap::new();
        for &(u, l) in icase::GROUP.iter() {
            m.entry(l).or_insert_with(|| vec![l]).push(u);
        }
        m
    })
}

/// A set of code units.
#[derive(Clone)]
struct Set(Vec<u64>);

impl Set {
    fn new() -> Set {
        Set(vec![0; 1024])
    }
    fn add(&mut self, u: u16) {
        self.0[(u >> 6) as usize] |= 1 << (u & 63);
    }
    fn has(&self, u: u16) -> bool {
        self.0[(u >> 6) as usize] & (1 << (u & 63)) != 0
    }
    fn units(&self) -> impl Iterator<Item = u16> + '_ {
        (0..=0xffffu16).filter(|&u| self.has(u))
    }
    /// The set as ranges, each `\uXXXX` or `\uXXXX-\uXXXX`: those outside
    /// the surrogates written into `out`, those within returned apart, each
    /// to be a class of its own (regress joins `😀` written side
    /// by side into one code point, which no single code unit matches).
    fn write(&self, out: &mut String) -> Vec<String> {
        let mut surrogates = Vec::new();
        let mut u: u32 = 0;
        while u <= 0xffff {
            if !self.has(u as u16) {
                u += 1;
                continue;
            }
            let from = u;
            // A run stops where the surrogates start and end.
            while u < 0xffff && self.has((u + 1) as u16) && u + 1 != 0xd800 && u != 0xdfff {
                u += 1;
            }
            let mut text = String::new();
            escaped(&mut text, from as u16);
            if u > from {
                text.push('-');
                escaped(&mut text, u as u16);
            }
            if (0xd800..0xe000).contains(&from) {
                surrogates.push(text);
            } else {
                out.push_str(&text);
            }
            u += 1;
        }
        surrogates
    }
}

fn escaped(out: &mut String, u: u16) {
    if (u as u8 as u16 == u) && (u as u8).is_ascii_alphanumeric() {
        out.push(u as u8 as char);
    } else {
        out.push_str(&format!("\\u{u:04x}"));
    }
}

/// One code unit as regress reads it without `u`: a surrogate as a class of
/// its own (see `Set::write`).
fn unit(out: &mut String, u: u16) {
    if (0xd800..0xe000).contains(&u) {
        out.push_str(&format!("[\\u{u:04x}]"));
    } else {
        escaped(out, u);
    }
}

#[derive(Clone, Copy)]
struct Flags {
    icase: bool,
    multiline: bool,
    dot_all: bool,
}

/// What an atom was, for the quantifier after it.
enum Kind {
    Atom,
    /// `^`, `$`, `\b`, `\B`: nothing to repeat.
    Assertion,
    /// `(?=…)`, `(?!…)`: quantified in Annex B, wrapped for regress.
    Lookahead,
    /// `(?<=…)`, `(?<!…)`: an invalid quantifier.
    Lookbehind,
}

/// One element of a class.
enum ClassAtom {
    Unit(u16),
    /// `\d`, `\D`, `\s`, `\S`, `\w`, `\W`.
    Escape(u16),
}

struct Parser<'a> {
    p: &'a [u16],
    i: usize,
    out: String,
    canon: bool,
    /// Capturing groups in the whole pattern.
    ncap: u32,
    /// Whether any group is named (then `\k` is a named reference).
    named: bool,
    /// Named groups by name: their numbers and where each stands.
    names: HashMap<Vec<u16>, Vec<(u32, Vec<(u32, u32)>)>>,
    /// Capturing groups opened so far.
    opened: u32,
    /// The disjunctions and alternatives the parser is in.
    path: Vec<(u32, u32)>,
    disjunctions: u32,
    /// A `\\k` that names no group (reported at the end).
    bad_k: bool,
    /// A `\\k` without `<name>`: reported as soon as a named group is
    /// opened after it (else at the end, with `bad_k`).
    early_bad_k: bool,
}

const fn c(ch: char) -> u16 {
    ch as u16
}

/// `source` read as JavaScriptCore does, written for regress; and whether
/// the text is to be matched by group (the `i` flag on the whole pattern).
fn translate(source: &str, icase: bool) -> Result<(String, bool), &'static str> {
    let p: Vec<u16> = source.encode_utf16().collect();
    let (ncap, named, i_modifier) = prescan(&p);
    let canon = icase && !i_modifier;
    let mut parser = Parser { p: &p, i: 0, out: String::new(), canon, ncap, named, names: HashMap::new(), opened: 0, path: Vec::new(), disjunctions: 0, bad_k: false, early_bad_k: false };
    let flags = Flags { icase, multiline: false, dot_all: false };
    parser.disjunction(flags)?;
    if parser.i < p.len() {
        // Only a `)` stops the top level early.
        return Err("unmatched parentheses");
    }
    if parser.bad_k {
        return Err("invalid \\k<> named backreference");
    }
    Ok((parser.out, canon))
}

/// The capturing groups, whether one is named, and whether a modifier
/// group names `i`.
fn prescan(p: &[u16]) -> (u32, bool, bool) {
    let (mut ncap, mut named, mut i_mod) = (0, false, false);
    let mut class = false;
    let mut i = 0;
    while i < p.len() {
        let ch = p[i];
        if ch == c('\\') {
            i += 2;
            continue;
        }
        if class {
            if ch == c(']') {
                class = false;
            }
        } else if ch == c('[') {
            class = true;
        } else if ch == c('(') {
            if p.get(i + 1) == Some(&c('?')) {
                match p.get(i + 2).copied() {
                    Some(x) if x == c('<') => {
                        if !matches!(p.get(i + 3).copied(), Some(y) if y == c('=') || y == c('!')) {
                            ncap += 1;
                            named = true;
                        }
                    }
                    _ => {
                        let mut j = i + 2;
                        while j < p.len() && [c('i'), c('m'), c('s'), c('-')].contains(&p[j]) {
                            i_mod |= p[j] == c('i');
                            j += 1;
                        }
                    }
                }
            } else {
                ncap += 1;
            }
        }
        i += 1;
    }
    (ncap, named, i_mod)
}

fn is_digit(u: u16) -> bool {
    (c('0')..=c('9')).contains(&u)
}

fn hex(u: u16) -> Option<u16> {
    char::from_u32(u32::from(u)).and_then(|ch| ch.to_digit(16)).map(|d| d as u16)
}

fn ascii_letter(u: u16) -> bool {
    u < 128 && (u as u8).is_ascii_alphabetic()
}

impl Parser<'_> {
    fn peek(&self) -> Option<u16> {
        self.p.get(self.i).copied()
    }

    fn at(&self, k: usize) -> Option<u16> {
        self.p.get(self.i + k).copied()
    }

    fn disjunction(&mut self, flags: Flags) -> Result<(), &'static str> {
        self.disjunctions += 1;
        let id = self.disjunctions;
        self.path.push((id, 0));
        loop {
            self.alternative(flags)?;
            if self.peek() == Some(c('|')) {
                self.i += 1;
                self.out.push('|');
                if let Some(last) = self.path.last_mut() {
                    last.1 += 1;
                }
                continue;
            }
            break;
        }
        self.path.pop();
        Ok(())
    }

    fn alternative(&mut self, flags: Flags) -> Result<(), &'static str> {
        while let Some(ch) = self.peek() {
            if ch == c('|') || ch == c(')') {
                return Ok(());
            }
            self.term(flags)?;
        }
        Ok(())
    }

    fn term(&mut self, flags: Flags) -> Result<(), &'static str> {
        let start = self.out.len();
        let ch = self.peek().unwrap_or(0);
        let kind = match ch {
            x if x == c('^') => {
                self.i += 1;
                self.out.push_str(if flags.multiline { "(?<![^\\n\\r\\u2028\\u2029])" } else { "^" });
                Kind::Assertion
            }
            x if x == c('$') => {
                self.i += 1;
                self.out.push_str(if flags.multiline { "(?![^\\n\\r\\u2028\\u2029])" } else { "$" });
                Kind::Assertion
            }
            x if x == c('(') => self.group(flags)?,
            x if x == c('[') => {
                self.class(flags)?;
                Kind::Atom
            }
            x if x == c('.') => {
                self.i += 1;
                self.out.push_str(if flags.dot_all { "[\\s\\S]" } else { "." });
                Kind::Atom
            }
            x if x == c('*') || x == c('+') || x == c('?') => return Err("nothing to repeat"),
            x if x == c('{') => {
                if self.quantifier_braces(self.i).is_some() {
                    return Err("nothing to repeat");
                }
                self.i += 1;
                self.literal(c('{'), flags);
                Kind::Atom
            }
            x if x == c('\\') => self.atom_escape(flags)?,
            x => {
                self.i += 1;
                self.literal(x, flags);
                Kind::Atom
            }
        };
        self.quantifier(start, kind)
    }

    /// `{n}`, `{n,}` or `{n,m}` at `at`: (n, m, the index after it).
    fn quantifier_braces(&self, at: usize) -> Option<(u64, Option<u64>, usize)> {
        let p = self.p;
        if p.get(at) != Some(&c('{')) {
            return None;
        }
        let number = |mut j: usize| -> Option<(u64, usize)> {
            let from = j;
            let mut n: u64 = 0;
            while j < p.len() && is_digit(p[j]) {
                n = n.saturating_mul(10).saturating_add(u64::from(p[j] - c('0')));
                j += 1;
            }
            (j > from).then_some((n, j))
        };
        let (min, j) = number(at + 1)?;
        match p.get(j).copied() {
            Some(x) if x == c('}') => Some((min, Some(min), j + 1)),
            Some(x) if x == c(',') => {
                if p.get(j + 1) == Some(&c('}')) {
                    return Some((min, None, j + 2));
                }
                let (max, k) = number(j + 1)?;
                (p.get(k) == Some(&c('}'))).then_some((min, Some(max), k + 1))
            }
            _ => None,
        }
    }

    fn quantifier(&mut self, start: usize, kind: Kind) -> Result<(), &'static str> {
        let Some(ch) = self.peek() else { return Ok(()) };
        let written = if ch == c('*') || ch == c('+') || ch == c('?') {
            self.i += 1;
            (ch as u8 as char).to_string()
        } else if let Some((min, max, next)) = self.quantifier_braces(self.i) {
            if max.is_some_and(|m| m < min) {
                return Err("numbers out of order in {} quantifier");
            }
            self.i = next;
            // No text is long enough to tell a larger count from this one.
            let clamp = |n: u64| n.min(u64::from(u32::MAX));
            match max {
                Some(m) if m == min => format!("{{{}}}", clamp(min)),
                Some(m) => format!("{{{},{}}}", clamp(min), clamp(m)),
                None => format!("{{{},}}", clamp(min)),
            }
        } else {
            return Ok(());
        };
        match kind {
            Kind::Assertion => return Err("nothing to repeat"),
            Kind::Lookbehind => return Err("invalid quantifier"),
            Kind::Lookahead => {
                self.out.insert_str(start, "(?:");
                self.out.push(')');
            }
            Kind::Atom => {}
        }
        self.out.push_str(&written);
        if self.peek() == Some(c('?')) {
            self.i += 1;
            self.out.push('?');
        }
        Ok(())
    }

    fn group(&mut self, flags: Flags) -> Result<Kind, &'static str> {
        self.i += 1;
        let mut inner = flags;
        let kind = if self.peek() == Some(c('?')) {
            match self.at(1) {
                Some(x) if x == c(':') => {
                    self.i += 2;
                    self.out.push_str("(?:");
                    Kind::Atom
                }
                Some(x) if x == c('=') || x == c('!') => {
                    self.i += 2;
                    self.out.push_str(if x == c('=') { "(?=" } else { "(?!" });
                    Kind::Lookahead
                }
                Some(x) if x == c('<') && matches!(self.at(2), Some(y) if y == c('=') || y == c('!')) => {
                    let y = self.at(2).unwrap_or(0);
                    self.i += 3;
                    self.out.push_str(if y == c('=') { "(?<=" } else { "(?<!" });
                    Kind::Lookbehind
                }
                Some(x) if x == c('<') => {
                    if self.early_bad_k {
                        return Err("invalid \\k<> named backreference");
                    }
                    self.i += 2;
                    let name = self.group_name().ok_or("invalid group specifier name")?;
                    self.opened += 1;
                    let here = (self.opened, self.path.clone());
                    if let Some(others) = self.names.get(&name) {
                        if others.iter().any(|(_, path)| !apart(path, &here.1)) {
                            return Err("duplicate group specifier name");
                        }
                    }
                    self.names.entry(name).or_default().push(here);
                    self.out.push('(');
                    Kind::Atom
                }
                _ => {
                    self.i += 1;
                    inner = self.modifiers(flags)?;
                    self.out.push_str("(?:");
                    Kind::Atom
                }
            }
        } else {
            self.opened += 1;
            self.out.push('(');
            Kind::Atom
        };
        self.disjunction(inner)?;
        if self.peek() != Some(c(')')) {
            return Err("missing )");
        }
        self.i += 1;
        self.out.push(')');
        Ok(kind)
    }

    /// `(?ims-ims:` after the `(?`: the flags inside.
    fn modifiers(&mut self, flags: Flags) -> Result<Flags, &'static str> {
        let (mut add, mut remove, mut dash) = (Vec::new(), Vec::new(), false);
        while let Some(ch) = self.peek() {
            if ch == c('-') {
                if dash {
                    return Err("invalid regular expression modifier");
                }
                dash = true;
            } else if ch == c('i') || ch == c('m') || ch == c('s') {
                if add.contains(&ch) || remove.contains(&ch) {
                    return Err("invalid regular expression modifier");
                }
                if dash { remove.push(ch) } else { add.push(ch) }
            } else {
                break;
            }
            self.i += 1;
        }
        match self.peek() {
            None if add.is_empty() && remove.is_empty() && !dash => return Err("unrecognized character after (?"),
            None => return Err("missing )"),
            Some(x) if x == c(':') => self.i += 1,
            Some(_) => return Err("unrecognized character after (?"),
        }
        if add.is_empty() && remove.is_empty() {
            return Err(if dash { "invalid regular expression modifier" } else { "unrecognized character after (?" });
        }
        let mut f = flags;
        for (list, on) in [(&add, true), (&remove, false)] {
            for &ch in list {
                match ch as u8 {
                    b'i' => f.icase = on,
                    b'm' => f.multiline = on,
                    _ => f.dot_all = on,
                }
            }
        }
        Ok(f)
    }

    /// A group name up to its `>` (consumed), `\u` escapes decoded.
    fn group_name(&mut self) -> Option<Vec<u16>> {
        let mut name = Vec::new();
        loop {
            let ch = self.peek()?;
            self.i += 1;
            if ch == c('>') {
                break;
            }
            let ch = if ch == c('\\') {
                if self.peek()? != c('u') {
                    return None;
                }
                self.i += 1;
                let v = self.unicode_escape_in_name()?;
                let mut buf = [0u16; 2];
                name.extend_from_slice(char::from_u32(v)?.encode_utf16(&mut buf));
                continue;
            } else {
                ch
            };
            name.push(ch);
        }
        let ok_start = |u: u16| u >= 128 || ascii_letter(u) || u == c('$') || u == c('_');
        let ok_part = |u: u16| ok_start(u) || is_digit(u);
        let first = *name.first()?;
        (ok_start(first) && name.iter().all(|&u| ok_part(u))).then_some(name)
    }

    /// After `\u` in a name: `XXXX` or `{X…}`.
    fn unicode_escape_in_name(&mut self) -> Option<u32> {
        if self.peek()? == c('{') {
            self.i += 1;
            let mut v: u32 = 0;
            let mut n = 0;
            while let Some(d) = self.peek().and_then(hex) {
                v = v.checked_mul(16)?.checked_add(u32::from(d))?;
                n += 1;
                self.i += 1;
            }
            if n == 0 || self.peek()? != c('}') || v > 0x10ffff {
                return None;
            }
            self.i += 1;
            return Some(v);
        }
        let mut v: u32 = 0;
        for _ in 0..4 {
            v = v * 16 + u32::from(hex(self.peek()?)?);
            self.i += 1;
        }
        Some(v)
    }

    /// A literal code unit, as the flags in force match it.
    fn literal(&mut self, u: u16, flags: Flags) {
        if self.canon {
            unit(&mut self.out, least()[u as usize]);
            return;
        }
        if flags.icase {
            if let Some(group) = members().get(&least()[u as usize]) {
                self.out.push('[');
                for &m in group {
                    escaped(&mut self.out, m);
                }
                self.out.push(']');
                return;
            }
        }
        unit(&mut self.out, u);
    }

    /// A legacy octal escape from `self.i` (its first digit, 0–7).
    fn octal(&mut self) -> u16 {
        let first = self.peek().unwrap_or(c('0')) - c('0');
        self.i += 1;
        let mut v = first;
        let more = if first <= 3 { 2 } else { 1 };
        for _ in 0..more {
            match self.peek() {
                Some(d) if (c('0')..=c('7')).contains(&d) => {
                    v = v * 8 + (d - c('0'));
                    self.i += 1;
                }
                _ => break,
            }
        }
        v
    }

    /// `\x` or `\u` with its digits from `self.i` (just past the letter):
    /// the value, or `None` (then the letter itself).
    fn hex_escape(&mut self, digits: usize) -> Option<u16> {
        let mut v: u16 = 0;
        for k in 0..digits {
            v = v * 16 + hex(self.at(k)?)?;
        }
        self.i += digits;
        Some(v)
    }

    /// An escape outside a class (`self.i` at the backslash).
    fn atom_escape(&mut self, flags: Flags) -> Result<Kind, &'static str> {
        let Some(e) = self.at(1) else { return Err("\\ at end of pattern") };
        let letter = e as u8 as char;
        let is_ascii = e < 128;
        if is_ascii && matches!(letter, 'b' | 'B') {
            self.i += 2;
            self.out.push('\\');
            self.out.push(letter);
            return Ok(Kind::Assertion);
        }
        if is_ascii && matches!(letter, 'd' | 'D' | 's' | 'S' | 'w' | 'W') {
            self.i += 2;
            self.out.push('\\');
            self.out.push(letter);
            return Ok(Kind::Atom);
        }
        if (c('1')..=c('9')).contains(&e) {
            // A backreference when there are that many groups, else (Annex
            // B) `\8` and `\9` are the digits and the rest an octal escape.
            let mut j = self.i + 1;
            let mut n: u64 = 0;
            while j < self.p.len() && is_digit(self.p[j]) {
                n = n.saturating_mul(10).saturating_add(u64::from(self.p[j] - c('0')));
                j += 1;
            }
            if n <= u64::from(self.ncap) {
                self.i = j;
                self.out.push_str(&format!("(?:\\{n})"));
                return Ok(Kind::Atom);
            }
            self.i += 1;
            let v = if e >= c('8') {
                self.i += 1;
                e
            } else {
                self.octal()
            };
            self.literal(v, flags);
            return Ok(Kind::Atom);
        }
        if e == c('0') {
            self.i += 1;
            let v = self.octal();
            self.literal(v, flags);
            return Ok(Kind::Atom);
        }
        if e == c('k') && self.named {
            // JavaScriptCore words a bad one only once the whole pattern
            // has been read: any other error comes first.
            self.i += 2;
            let back = self.i;
            let name = if self.peek() == Some(c('<')) {
                self.i += 1;
                self.group_name()
            } else {
                None
            };
            // Defined anywhere in the pattern, before or after.
            let malformed = name.is_none();
            let numbers = name.map(|n| self.all_named(&n)).unwrap_or_default();
            if numbers.is_empty() {
                self.bad_k = true;
                self.early_bad_k |= malformed;
                self.i = back;
                return Ok(Kind::Atom);
            }
            self.out.push_str("(?:");
            for n in numbers {
                self.out.push_str(&format!("(?:\\{n})"));
            }
            self.out.push(')');
            return Ok(Kind::Atom);
        }
        if e == c('c') {
            match self.at(2) {
                Some(l) if ascii_letter(l) => {
                    self.i += 3;
                    self.literal(l % 32, flags);
                }
                _ => {
                    // Annex B: the backslash itself; the `c` is read next.
                    self.i += 1;
                    self.literal(c('\\'), flags);
                }
            }
            return Ok(Kind::Atom);
        }
        self.i += 2;
        let v = self.char_escape(e);
        self.literal(v, flags);
        Ok(Kind::Atom)
    }

    /// The value of `\e` (`self.i` just past `e`) for the escapes both
    /// places share: `\f\n\r\t\v`, `\xHH`, `\uHHHH`, anything else itself.
    fn char_escape(&mut self, e: u16) -> u16 {
        if e >= 128 {
            return e;
        }
        match e as u8 {
            b'f' => 0x0c,
            b'n' => 0x0a,
            b'r' => 0x0d,
            b't' => 0x09,
            b'v' => 0x0b,
            b'x' => self.hex_escape(2).unwrap_or(e),
            b'u' => self.hex_escape(4).unwrap_or(e),
            _ => e,
        }
    }

    /// Every group with this name, by number, found in a pass of its own
    /// (a reference may come before the group).
    fn all_named(&self, name: &[u16]) -> Vec<u32> {
        let p = self.p;
        let mut found = Vec::new();
        let (mut n, mut class, mut i) = (0u32, false, 0usize);
        while i < p.len() {
            let ch = p[i];
            if ch == c('\\') {
                i += 2;
                continue;
            }
            if class {
                class = ch != c(']');
            } else if ch == c('[') {
                class = true;
            } else if ch == c('(') {
                if p.get(i + 1) == Some(&c('?')) {
                    if p.get(i + 2) == Some(&c('<')) && !matches!(p.get(i + 3).copied(), Some(y) if y == c('=') || y == c('!')) {
                        n += 1;
                        let mut sub = Parser { p, i: i + 3, out: String::new(), canon: false, ncap: 0, named: false, names: HashMap::new(), opened: 0, path: Vec::new(), disjunctions: 0, bad_k: false, early_bad_k: false };
                        if sub.group_name().as_deref() == Some(name) {
                            found.push(n);
                        }
                    }
                } else {
                    n += 1;
                }
            }
            i += 1;
        }
        found
    }

    /// A class, `self.i` at its `[`.
    fn class(&mut self, flags: Flags) -> Result<(), &'static str> {
        self.i += 1;
        let negate = self.peek() == Some(c('^'));
        if negate {
            self.i += 1;
        }
        let mut set = Set::new();
        let mut escapes = String::new();
        let add = |a: &ClassAtom, set: &mut Set, escapes: &mut String| match a {
            ClassAtom::Unit(u) => set.add(*u),
            ClassAtom::Escape(e) => {
                escapes.push('\\');
                escapes.push(*e as u8 as char);
            }
        };
        loop {
            let Some(ch) = self.peek() else { return Err("missing terminating ] for character class") };
            if ch == c(']') {
                self.i += 1;
                break;
            }
            let a = self.class_atom()?;
            if self.peek() == Some(c('-')) && self.at(1).is_some_and(|n| n != c(']')) {
                self.i += 1;
                let b = self.class_atom()?;
                match (&a, &b) {
                    (ClassAtom::Unit(x), ClassAtom::Unit(y)) => {
                        if x > y {
                            return Err("range out of order in character class");
                        }
                        for u in *x..=*y {
                            set.add(u);
                        }
                    }
                    _ => {
                        add(&a, &mut set, &mut escapes);
                        set.add(c('-'));
                        add(&b, &mut set, &mut escapes);
                    }
                }
            } else {
                add(&a, &mut set, &mut escapes);
            }
        }
        // Case: the units the class matches, by group.
        let set = if self.canon {
            let mut s = Set::new();
            for u in set.units() {
                s.add(least()[u as usize]);
            }
            s
        } else if flags.icase {
            let mut s = set.clone();
            for u in set.units() {
                if let Some(group) = members().get(&least()[u as usize]) {
                    for &m in group {
                        s.add(m);
                    }
                }
            }
            s
        } else {
            set
        };
        let mut body = String::new();
        let surrogates: Vec<String> = set.write(&mut body).into_iter().map(|r| format!("[{r}]")).collect();
        body.push_str(&escapes);
        if negate {
            let rest = if body.is_empty() { "[\\s\\S]".to_string() } else { format!("[^{body}]") };
            // One atom, for the quantifier after it.
            self.out.push_str(&if surrogates.is_empty() { rest } else { format!("(?:(?!{}){rest})", surrogates.join("|")) });
        } else {
            let mut parts = surrogates;
            if !body.is_empty() {
                parts.insert(0, format!("[{body}]"));
            }
            match parts.len() {
                0 => self.out.push_str("(?!)"),
                1 => self.out.push_str(&parts[0]),
                _ => self.out.push_str(&format!("(?:{})", parts.join("|"))),
            }
        }
        Ok(())
    }

    /// One element of a class.
    fn class_atom(&mut self) -> Result<ClassAtom, &'static str> {
        let ch = self.peek().ok_or("missing terminating ] for character class")?;
        if ch != c('\\') {
            self.i += 1;
            return Ok(ClassAtom::Unit(ch));
        }
        let Some(e) = self.at(1) else { return Err("\\ at end of pattern") };
        if e < 128 && matches!(e as u8, b'd' | b'D' | b's' | b'S' | b'w' | b'W') {
            self.i += 2;
            return Ok(ClassAtom::Escape(e));
        }
        if e == c('b') {
            self.i += 2;
            return Ok(ClassAtom::Unit(0x08));
        }
        if e == c('c') {
            return Ok(match self.at(2) {
                Some(l) if ascii_letter(l) || is_digit(l) || l == c('_') => {
                    self.i += 3;
                    ClassAtom::Unit(l % 32)
                }
                _ => {
                    self.i += 1;
                    ClassAtom::Unit(c('\\'))
                }
            });
        }
        if (c('0')..=c('7')).contains(&e) {
            self.i += 1;
            return Ok(ClassAtom::Unit(self.octal()));
        }
        if e == c('k') && self.named {
            self.bad_k = true;
            self.early_bad_k = true;
        }
        self.i += 2;
        Ok(ClassAtom::Unit(self.char_escape(e)))
    }
}

/// Whether two named groups stand in different alternatives of one
/// disjunction (so the same name may be used for both).
fn apart(a: &[(u32, u32)], b: &[(u32, u32)]) -> bool {
    for (x, y) in a.iter().zip(b) {
        if x == y {
            continue;
        }
        return x.0 == y.0;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(p: &str, flags: &str, s: &str) -> Result<bool, String> {
        Grep::new(p, flags == "i").map(|g| g.test(s))
    }

    /// Answers bun 1.4.4 gives (`new RegExp(p, flags).test(s)`).
    #[test]
    fn as_bun_answers() {
        let yes: &[(&str, &str, &str)] = &[
            ("\\W", "i", "ſ"),
            ("(a)\\1", "i", "aA"),
            ("\\u{41}", "i", "UUUUUUUUUUUUUUUUUUUUUUUUUUUUUUUUUUUUUUUUU"),
            ("\\x4", "i", "X4"),
            ("\\c1", "i", "\\C1"),
            ("[\\c1]", "i", "\u{11}"),
            ("\\p{L}", "i", "P{L}"),
            ("\\k", "i", "K"),
            ("(?<n>a)\\k<n>", "i", "aA"),
            ("\\141", "i", "A"),
            ("\\8", "i", "8"),
            ("[\\8]", "", "8"),
            ("(?i:a)", "", "A"),
            ("(?i:[a-c])", "", "B"),
            ("[a-c]", "i", "B"),
            ("[\\u0391-\\u03a9]", "i", "σ"),
            ("[\\u03c3]", "i", "ς"),
            ("σ", "i", "Σ"),
            ("デプロイ", "i", "本番デプロイ完了"),
            ("ΣΊΣΥΦΟΣ", "i", "σίσυφος"),
            ("a{", "", "a{"),
            ("}", "", "}"),
            ("]", "", "]"),
            ("(?=a)+", "", "a"),
            ("[\\B]", "", "B"),
            ("[\\k]", "", "k"),
            ("\\k<a>(?<a>x)", "", "x"),
            ("(?m-s:a)", "", "a"),
            ("(?i-:a)", "", "A"),
            ("(?:(?<a>x)|(?<a>y))\\k<a>", "", "yy"),
            ("a{3,4294967296}", "", "aaa"),
            ("\\c", "", "\\c"),
            ("\\cJ", "", "\n"),
            ("[\\c_]", "", "\u{1f}"),
            ("[\\c*]", "", "\\"),
            ("[\\c*]", "", "c"),
            ("\\c*", "", "\\c*"),
            ("(a)\\10", "", "a\u{8}"),
            ("(a)\\2", "", "a\u{2}"),
            ("\\18", "", "\u{1}8"),
            ("\\08", "", "\u{0}8"),
            ("\\400", "", " 0"),
            ("\\377", "", "ÿ"),
            ("[\\400]", "", "0"),
            ("(a)(b)(c)(d)(e)(f)(g)(h)(i)(j)\\10", "", "abcdefghijj"),
            ("[\\w-a]", "", "-"),
            ("[a-\\w]", "", "-"),
            ("[--0]", "", "/"),
            ("[^]", "", "\n"),
            ("(?<$>a)", "", "a"),
            ("(?<a\\u0062>.)\\k<ab>", "", "xx"),
            ("(?<ü>.)\\k<ü>", "", "xx"),
            ("(?<\\u{61}>.)\\k<a>", "", "xx"),
            ("x{,2}", "", "x{,2}"),
            ("x{2,1", "", "x{2,1"),
            ("x{1,2}{", "", "x{"),
            ("(?m:^a)", "", "b\na"),
            ("(?s:.)", "", "\n"),
            ("(?i-m:a)", "", "A"),
            ("(?<a>x)|((?<a>y)|(?<a>z))", "", "z"),
            ("\\cé", "", "\\cé"),
            ("😀", "i", "x😀"),
            ("[😀]", "", "\u{1f600}"),
            ("[^k😀]{0,2}.", "", "😀"),
            ("i", "i", "I"),
        ];
        for &(p, f, s) in yes {
            assert_eq!(t(p, f, s), Ok(true), "/{p}/{f} on {s:?}");
        }
        let no: &[(&str, &str, &str)] = &[
            ("\\w", "i", "ſ"),
            ("\\w", "i", "\u{212a}"),
            ("\\W", "i", "s"),
            ("[^a]", "i", "A"),
            ("[\\W]", "i", "S"),
            ("\\bs", "i", "ſ"),
            ("\\u{41}", "", "A"),
            ("(?-i:a)", "i", "A"),
            ("i", "i", "\u{130}"),
            ("\u{131}", "i", "I"),
            ("\u{130}", "i", "i"),
            ("ß", "i", "SS"),
            ("ß", "i", "ẞ"),
            ("[]", "", "a"),
            ("a{4294967296}", "", "a"),
            ("(?i:(?-i:a))", "", "A"),
            ("(?i:\\u017f)", "", "s"),
            ("\\u017f", "i", "S"),
            ("\\u212a", "i", "k"),
            ("\\u0264", "i", "\u{a7cb}"),
            ("((?<a>x)|(?<a>y))", "", ""),
            ("x", "", "X"),
        ];
        for &(p, f, s) in no {
            assert_eq!(t(p, f, s), Ok(false), "/{p}/{f} on {s:?}");
        }
        let errors: &[(&str, &str)] = &[
            ("(", "missing )"),
            ("{1}", "nothing to repeat"),
            ("x{2,1}", "numbers out of order in {} quantifier"),
            ("(?<a>x)(?<a>y)", "duplicate group specifier name"),
            ("(?<a>.)(?<a>.)", "duplicate group specifier name"),
            ("(?<a>x)(?:(?<a>y))", "duplicate group specifier name"),
            ("(?:(?<a>x)|y)(?<a>z)", "duplicate group specifier name"),
            ("(?<=a)+", "invalid quantifier"),
            ("(?<=a){2}", "invalid quantifier"),
            ("(?<!a)?", "invalid quantifier"),
            ("a**", "nothing to repeat"),
            ("a{2}{3}", "nothing to repeat"),
            ("a?+", "nothing to repeat"),
            ("[b-a]", "range out of order in character class"),
            ("\\", "\\ at end of pattern"),
            ("[\\", "\\ at end of pattern"),
            ("[", "missing terminating ] for character class"),
            (")", "unmatched parentheses"),
            ("(?x)", "unrecognized character after (?"),
            ("(?ix:a)", "unrecognized character after (?"),
            ("(?i)a", "unrecognized character after (?"),
            ("(?", "unrecognized character after (?"),
            ("(?i", "missing )"),
            ("(?<1a>x)", "invalid group specifier name"),
            ("(?<a", "invalid group specifier name"),
            ("(?<>a)", "invalid group specifier name"),
            ("(?<a-b>.)", "invalid group specifier name"),
            ("(?<a>", "missing )"),
            ("\\k<a>(?<b>x)", "invalid \\k<> named backreference"),
            ("(?<a>x)[\\k]", "invalid \\k<> named backreference"),
            ("(?<a>x)\\k", "invalid \\k<> named backreference"),
            ("(?<a>x)\\k<b>", "invalid \\k<> named backreference"),
            ("(?<a>x)\\k<a", "invalid \\k<> named backreference"),
            ("\\k(?<n>x)a**", "invalid \\k<> named backreference"),
            ("(?<n>x)\\k$?", "nothing to repeat"),
            ("\\k<z>(?<n>x)\\k$?", "nothing to repeat"),
            ("(?<n>x)\\k(", "missing )"),
            ("(?<n>(?!\\k))(?<n>y)", "invalid \\k<> named backreference"),
            ("(?<a>x)\\k(?<a>y)a**", "invalid \\k<> named backreference"),
            ("(?<a>x)\\k<b>(?<a>y)a**", "duplicate group specifier name"),
            ("(?<a>x)[\\k](?<a>y)", "invalid \\k<> named backreference"),
            ("(?<a>x)\\k(?<=a)+", "invalid quantifier"),
            ("(?i-i:a)", "invalid regular expression modifier"),
            ("(?ii:a)", "invalid regular expression modifier"),
            ("(?-:a)", "invalid regular expression modifier"),
            ("(?--i:a)", "invalid regular expression modifier"),
            ("^*", "nothing to repeat"),
            ("$+", "nothing to repeat"),
            ("\\b*", "nothing to repeat"),
            ("\\B{2}", "nothing to repeat"),
            ("\\b?", "nothing to repeat"),
            ("{2,}", "nothing to repeat"),
        ];
        for &(p, m) in errors {
            assert_eq!(t(p, "", "x"), Err(format!("Invalid regular expression: {m}")), "/{p}/");
        }
    }

    /// What the -i rewriting rests on: `\d`, `\s`, `\w` and their
    /// complements hold whole groups (so they need no case added), and the
    /// table is in order.
    #[test]
    fn groups_keep_to_the_escapes() {
        let word = |u: u16| u < 128 && ((u as u8).is_ascii_alphanumeric() || u == c('_'));
        for (&l, group) in members() {
            assert!(group.iter().all(|&m| word(m) == word(l)), "group of {l:#x}");
            assert!(group.iter().all(|&m| is_digit(m) == is_digit(l)), "group of {l:#x}");
            let space = |u: u16| char::from_u32(u32::from(u)).is_some_and(|ch| ch.is_whitespace() || ch == '\u{feff}');
            assert!(group.iter().all(|&m| space(m) == space(l)), "group of {l:#x}");
        }
        assert!(icase::GROUP.windows(2).all(|w| w[0].0 < w[1].0));
        assert!(icase::GROUP.iter().all(|&(u, l)| l < u));
    }
}

