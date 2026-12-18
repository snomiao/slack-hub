//! ECMAScript regular expressions as the TypeScript runs them: regress, over
//! the text's UTF-16 code units (code points with the `u` flag), so that every
//! index, every capture and every `.length` is the one JavaScript gives. For
//! patterns that come from data (the locale packs' `choice_patterns`) and for
//! the TypeScript's own Unicode-property patterns (mentions, the duplicate
//! guard), where a hand-written matcher would only guess.

/// A compiled `new RegExp(source, flags)`.
pub struct Re {
    re: regress::Regex,
    unicode: bool,
}

/// One match: code-unit ranges of the whole match and of each group.
pub struct Match {
    pub start: usize,
    pub end: usize,
    pub groups: Vec<Option<(usize, usize)>>,
    /// The named groups, `(?<name>…)`, by name.
    pub names: Vec<(String, Option<(usize, usize)>)>,
}

impl Match {
    /// Group `i` (0: the whole match) as text, `None` when it did not take part.
    pub fn text(&self, s: &[u16], i: usize) -> Option<String> {
        let (a, b) = if i == 0 { (self.start, self.end) } else { (*self.groups.get(i - 1)?)? };
        Some(String::from_utf16_lossy(&s[a..b]))
    }
}

/// `s` as JavaScript holds it.
pub fn utf16(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

impl Re {
    /// `new RegExp(source, flags)`; `Err` where it throws. `g` changes nothing
    /// here (`all` and `replace_all` are the global forms); `y`, `d` and `v`
    /// are not taken.
    pub fn new(source: &str, flags: &str) -> Result<Re, String> {
        let mut f = regress::Flags::default();
        let mut seen = String::new();
        for c in flags.chars() {
            if seen.contains(c) {
                return Err(format!("duplicate flag {c}"));
            }
            seen.push(c);
            match c {
                'g' => {}
                'i' => f.icase = true,
                'm' => f.multiline = true,
                's' => f.dot_all = true,
                'u' => f.unicode = true,
                _ => return Err(format!("flag {c} is not supported")),
            }
        }
        let re = regress::Regex::with_flags(source, f).map_err(|e| e.to_string())?;
        Ok(Re { re, unicode: f.unicode })
    }

    /// The first match at or after `from`, as RegExpBuiltinExec finds it.
    pub fn exec(&self, s: &[u16], from: usize) -> Option<Match> {
        if from > s.len() {
            return None;
        }
        let m = if self.unicode { self.re.find_from_utf16(s, from).next() } else { self.re.find_from_ucs2(s, from).next() }?;
        let names = m.named_groups().map(|(n, r)| (n.to_string(), r.map(|r| (r.start, r.end)))).collect();
        Some(Match { start: m.range.start, end: m.range.end, groups: m.captures.iter().map(|c| c.as_ref().map(|r| (r.start, r.end))).collect(), names })
    }

    /// `re.test(s)` for a regex without `g`.
    pub fn test(&self, s: &str) -> bool {
        self.exec(&utf16(s), 0).is_some()
    }

    /// `s.matchAll(re)` (or a global `replace`): every match, an empty one
    /// stepping on by one code unit (one code point with `u`).
    pub fn all(&self, s: &[u16]) -> Vec<Match> {
        let mut out = Vec::new();
        let mut at = 0;
        while let Some(m) = self.exec(s, at) {
            at = if m.end == m.start { self.advance(s, m.end) } else { m.end };
            out.push(m);
            if at > s.len() {
                break;
            }
        }
        out
    }

    /// ECMAScript AdvanceStringIndex.
    fn advance(&self, s: &[u16], i: usize) -> usize {
        if !self.unicode || i + 1 >= s.len() {
            return i + 1;
        }
        if (0xD800..0xDC00).contains(&s[i]) && (0xDC00..0xE000).contains(&s[i + 1]) {
            i + 2
        } else {
            i + 1
        }
    }

    /// `s.replace(re, f)` for a global `re`: each match replaced by what `f`
    /// returns for it.
    pub fn replace_all(&self, s: &str, mut f: impl FnMut(&Match, &[u16]) -> String) -> String {
        let u = utf16(s);
        let mut out: Vec<u16> = Vec::with_capacity(u.len());
        let mut last = 0;
        for m in self.all(&u) {
            out.extend_from_slice(&u[last..m.start]);
            out.extend(f(&m, &u).encode_utf16());
            last = m.end;
        }
        out.extend_from_slice(&u[last..]);
        String::from_utf16_lossy(&out)
    }

    /// `s.replace(re, text)` for a global `re`, with a replacement holding no `$`.
    pub fn replace_all_str(&self, s: &str, text: &str) -> String {
        self.replace_all(s, |_, _| text.to_string())
    }

    /// `s.replace(re, replacement)` for a global `re`: each match replaced by
    /// GetSubstitution of `replacement` (`$$`, `$&`, `` $` ``, `$'`, `$n`,
    /// `$nn`, `$<name>`).
    pub fn replace_all_subst(&self, s: &str, replacement: &str) -> String {
        let rep = utf16(replacement);
        self.replace_all(s, |m, u| String::from_utf16_lossy(&substitution(&rep, u, m)))
    }
}

/// ECMAScript GetSubstitution, over code units.
fn substitution(rep: &[u16], s: &[u16], m: &Match) -> Vec<u16> {
    const DOLLAR: u16 = b'$' as u16;
    let digit = |c: Option<&u16>| c.filter(|c| (u16::from(b'0')..=u16::from(b'9')).contains(c)).map(|c| usize::from(c - u16::from(b'0')));
    let group = |out: &mut Vec<u16>, g: Option<(usize, usize)>| {
        if let Some((a, b)) = g {
            out.extend_from_slice(&s[a..b]);
        }
    };
    let n = m.groups.len();
    let mut out = Vec::new();
    let mut i = 0;
    while i < rep.len() {
        let c = rep[i];
        if c != DOLLAR || i + 1 == rep.len() {
            out.push(c);
            i += 1;
            continue;
        }
        let next = rep[i + 1];
        match char::from_u32(u32::from(next)) {
            Some('$') => {
                out.push(DOLLAR);
                i += 2;
            }
            Some('&') => {
                out.extend_from_slice(&s[m.start..m.end]);
                i += 2;
            }
            Some('`') => {
                out.extend_from_slice(&s[..m.start]);
                i += 2;
            }
            Some('\'') => {
                out.extend_from_slice(&s[m.end.min(s.len())..]);
                i += 2;
            }
            Some('0'..='9') => {
                let d1 = digit(rep.get(i + 1)).unwrap_or(0);
                let two = digit(rep.get(i + 2)).map(|d2| d1 * 10 + d2).filter(|&nn| (1..=n).contains(&nn));
                match two {
                    Some(nn) => {
                        group(&mut out, m.groups[nn - 1]);
                        i += 3;
                    }
                    None if (1..=n).contains(&d1) => {
                        group(&mut out, m.groups[d1 - 1]);
                        i += 2;
                    }
                    None => {
                        out.push(DOLLAR);
                        i += 1;
                    }
                }
            }
            Some('<') if !m.names.is_empty() => match rep[i + 2..].iter().position(|&c| c == u16::from(b'>')) {
                Some(len) => {
                    let name = String::from_utf16_lossy(&rep[i + 2..i + 2 + len]);
                    group(&mut out, m.names.iter().find(|(n, _)| *n == name).and_then(|(_, g)| *g));
                    i += 2 + len + 1;
                }
                None => {
                    out.push(DOLLAR);
                    i += 1;
                }
            },
            _ => {
                out.push(DOLLAR);
                i += 1;
            }
        }
    }
    out
}

/// The message of the SyntaxError `new RegExp(source)` throws in
/// JavaScriptCore, for a pattern regress refuses (`error` is regress's
/// text): JavaScriptCore's own words where the cause is plain (a
/// parenthesis or bracket left open, a quantifier with nothing to repeat, a
/// `\` at the end), regress's otherwise.
pub fn syntax_error(source: &str, error: &str) -> String {
    let opens = source.matches('(').count();
    let closes = source.matches(')').count();
    let why = match error {
        "Unbalanced parenthesis" if opens > closes => "missing )",
        "Unbalanced parenthesis" => "unmatched parentheses",
        "Unbalanced bracket" => "missing terminating ] for character class",
        "Invalid quantifier" | "Quantifier not allowed here" | "Invalid atom character" => "nothing to repeat",
        "Incomplete escape" | "Unterminated escape" => "\\ at end of pattern",
        "Invalid character range" => "range out of order in character class",
        "Invalid braced quantifier" => "numbers out of order in {} quantifier",
        "Duplicate capture group name" => "duplicate group specifier name",
        "Invalid token at named capture group identifier" => "invalid group specifier name",
        "Invalid group modifier" => "unrecognized character after (?",
        other => other,
    };
    format!("Invalid regular expression: {why}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indices_are_utf16() {
        let re = Re::new("(?<![A-Za-z])@(\\p{Script=Han}+)", "gu").unwrap();
        let s = utf16("a 𠀋@𠀋𠀋 x@山田 @山田");
        let all = re.all(&s);
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].text(&s, 1).as_deref(), Some("𠀋𠀋"));
        assert_eq!((all[0].start, all[0].end), (4, 9));
        assert_eq!(all[1].text(&s, 1).as_deref(), Some("山田"));
        // Without `u`, `.` is one code unit: half of a surrogate pair.
        let dot = Re::new("\\\\(.)", "gs").unwrap();
        let s = utf16("\\😀");
        assert_eq!(dot.all(&s)[0].end, 2);
        assert!(Re::new("[", "").is_err());
        assert!(Re::new("a", "gg").is_err());
        let empty = Re::new("x*", "g").unwrap();
        assert_eq!(empty.replace_all_str("abc", "-"), "-a-b-c-");
        assert!(Re::new("\\bhi\\b", "i").unwrap().test("oh HI there"));
    }

    #[test]
    fn substitution_is_get_substitution() {
        let re = Re::new("<@U1(2)(?<x>3)?\\|[^>]*>", "g").unwrap();
        assert_eq!(re.replace_all_subst("a<@U123|b>c<@U12|d>", "[$$|$&|$`|$'|$1|$2|$3|$01|$10|$0|$<x>|$<y>|$<x|$]"), "a[$|<@U123|b>|a|c<@U12|d>|2|3|$3|2|20|$0|3||$<x|$]c[$|<@U12|d>|a<@U123|b>c||2||$3|2|20|$0|||$<x|$]");
        let plain = Re::new("b", "g").unwrap();
        assert_eq!(plain.replace_all_subst("abc", "$<x>$1"), "a$<x>$1c");
    }

    #[test]
    fn syntax_errors_in_javascriptcores_words() {
        let err = |src: &str| syntax_error(src, &Re::new(src, "g").err().unwrap());
        assert_eq!(err("<@U1234567(8\\|[^>]*>"), "Invalid regular expression: missing )");
        assert_eq!(err("<@U12345678)\\|[^>]*>"), "Invalid regular expression: unmatched parentheses");
        assert_eq!(err("<@U12345678?*\\|[^>]*>"), "Invalid regular expression: nothing to repeat");
        assert!(Re::new("<@U1234567[8\\|[^>]*>", "g").is_ok());
    }
}
