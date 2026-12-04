//! The secret rules of ts/redact.ts (`secretRules()`), built as the
//! TypeScript builds them: gitleaks' rules from ts/vendor/gitleaks.toml
//! (`loadGitleaksRules`: the TOML read, every Go RE2 regex converted to
//! JavaScript by `goToJs`, the global allowlist and stopwords added to each
//! rule, a rule's allowlists sorted by what they test), then OWN_RULES.
//!
//! The TOML is the one the package ships, built into the binary; the
//! reader here takes the TOML that file is written in (tables, arrays of
//! tables, strings of every kind, numbers, booleans, arrays) and nothing
//! more. A unit test checks that the rules come out as bun has them:
//! tests/parity/redact.json records the SHA-256 of bun's rules (their
//! RegExp `source` and `flags`, keywords, entropy, group, allowlists,
//! stopwords), which the test computes again from these.

use std::sync::OnceLock;

/// The rules TOML, as ts/redact.ts reads it from the package.
const GITLEAKS_TOML: &str = include_str!("../../ts/vendor/gitleaks.toml");

/// A regex as `new RegExp(source, flags)` is given it.
#[derive(Clone, Debug, PartialEq)]
pub struct Pat {
    pub source: String,
    pub flags: String,
}

/// ts/redact.ts SecretRule. `re` is run with `g` and `d`.
#[derive(Clone, Debug, PartialEq)]
pub struct Rule {
    pub id: String,
    pub re: Pat,
    /// Lowercase; the rule runs only when the text contains one of them.
    pub keywords: Vec<String>,
    pub entropy: Option<f64>,
    pub group: Option<usize>,
    /// Allowlist regexes tested against the secret…
    pub allow: Vec<Pat>,
    /// …against the whole match…
    pub allow_match: Vec<Pat>,
    /// …and against the line the match is on.
    pub allow_line: Vec<Pat>,
    /// Lowercase.
    pub stop: Vec<String>,
}

/// gitleaks' rules + ours, built once; `None` when the TOML could not be
/// read as the TypeScript reads it (never, for the TOML the package ships:
/// a unit test reads it).
pub fn rules() -> Option<&'static [Rule]> {
    static RULES: OnceLock<Option<Vec<Rule>>> = OnceLock::new();
    RULES
        .get_or_init(|| {
            let mut rules = load_gitleaks_rules(GITLEAKS_TOML).ok()?;
            rules.extend(own_rules());
            Some(rules)
        })
        .as_deref()
}

fn pat(source: &str, flags: &str) -> Pat {
    Pat { source: source.into(), flags: flags.into() }
}

/// ts/redact.ts OWN_RULES, their sources as bun's RegExp gives them (the
/// transpiler writes the non-ASCII of a regex literal as `\u` escapes).
fn own_rules() -> Vec<Rule> {
    let rule = |id: &str, re: Pat, keywords: &[&str], entropy: Option<f64>, allow: Vec<Pat>| Rule {
        id: id.into(),
        re,
        keywords: keywords.iter().map(|k| k.to_string()).collect(),
        entropy,
        group: Some(1),
        allow,
        allow_match: Vec::new(),
        allow_line: Vec::new(),
        stop: Vec::new(),
    };
    vec![
        rule(
            "url-secret-param",
            pat(r#"[?&](?:access_token|token|key|api_key|apikey|secret|client_secret|password|passwd|pwd|sig|signature)=([^&\s#<>"'|]{6,})"#, "i"),
            &["="],
            None,
            vec![pat(r"^(?:x+|\*+|\.\.\.|your[-_]?\w*|xxx\w*)$", "i")],
        ),
        rule("sk-key", pat(r"\b(sk-(?:proj-|ant-|or-v1-|svcacct-)?[A-Za-z0-9_-]{20,})", ""), &["sk-"], Some(3.5), Vec::new()),
        rule(
            "otp-code",
            pat(r"(?:code|\u30B3\u30FC\u30C9|otp|pin|passcode|\u8A8D\u8A3C|\u78BA\u8A8D\u756A\u53F7|\u30EF\u30F3\u30BF\u30A4\u30E0)[^\d\n]{0,20}(?<![\d.])(\d{6})(?![\d.])", "i"),
            &[],
            None,
            Vec::new(),
        ),
    ]
}

/// ts/redact.ts goToJs: Go RE2 → JavaScript. A leading `(?i)`/`(?s)` becomes
/// a flag; a mid-pattern `(?i)` a scoped `(?i:…)` to the end of its group,
/// closed and reopened around each `|`; `(?P<n>` → `(?<n>`; POSIX classes
/// spelled out; `\z` → `$`.
pub fn go_to_js(src: &str) -> Pat {
    let mut flags = String::new();
    let mut src = src.to_string();
    // `/^\(\?([is]+)\)/`, as often as it is there.
    while let Some(rest) = src.strip_prefix("(?") {
        let n = rest.bytes().take_while(|b| matches!(b, b'i' | b's')).count();
        if n == 0 || rest.as_bytes().get(n) != Some(&b')') {
            break;
        }
        flags.push_str(&rest[..n]);
        src = rest[n + 1..].to_string();
    }
    let src = src
        .replace("(?P<", "(?<")
        .replace("\\z", "$")
        .replace("[[:alnum:]]", "[A-Za-z0-9]")
        .replace("[:alnum:]", "A-Za-z0-9")
        .replace("[:alpha:]", "A-Za-z")
        .replace("[:digit:]", "0-9")
        .replace("[:space:]", "\\s");
    let s: Vec<char> = src.chars().collect();
    let mut out = String::new();
    // Per open group: the scoped (?i: opened inside it.
    let mut closers: Vec<usize> = Vec::new();
    let mut extra = 0;
    let mut i = 0;
    while i < s.len() {
        let c = s[i];
        if c == '\\' {
            out.push(c);
            if let Some(&n) = s.get(i + 1) {
                out.push(n);
            }
            i += 2;
            continue;
        }
        if c == '[' {
            // A character class, verbatim.
            let mut j = i + 1;
            if s.get(j) == Some(&'^') {
                j += 1;
            }
            if s.get(j) == Some(&']') {
                j += 1;
            }
            while j < s.len() && s[j] != ']' {
                if s[j] == '\\' {
                    j += 1;
                }
                j += 1;
            }
            out.extend(&s[i..(j + 1).min(s.len())]);
            i = j + 1;
            continue;
        }
        if s[i..].starts_with(&['(', '?', 'i', ')']) {
            out.push_str("(?i:");
            extra += 1;
            i += 4;
            continue;
        }
        match c {
            '(' => {
                closers.push(extra);
                extra = 0;
                out.push(c);
            }
            ')' => {
                out.push_str(&")".repeat(extra));
                extra = closers.pop().unwrap_or(0);
                out.push(c);
            }
            '|' if extra > 0 => {
                out.push_str(&")".repeat(extra));
                out.push('|');
                out.push_str(&"(?i:".repeat(extra));
            }
            _ => out.push(c),
        }
        i += 1;
    }
    out.push_str(&")".repeat(extra));
    // `[...new Set(flags)].join("")`.
    let mut seen = String::new();
    for f in flags.chars() {
        if !seen.contains(f) {
            seen.push(f);
        }
    }
    Pat { source: out, flags: seen }
}

/// ts/redact.ts loadGitleaksRules: the rules of a gitleaks TOML (path-only
/// rules, without a regex, are left out).
pub fn load_gitleaks_rules(text: &str) -> Result<Vec<Rule>, String> {
    let doc = toml::parse(text)?;
    let lower = |v: &toml::Value| -> Result<String, String> {
        let s = match v {
            toml::Value::Str(s) => s.clone(),
            toml::Value::Num(n) => crate::js::num_to_string(*n),
            _ => return Err("a stopword or keyword that is not a string".into()),
        };
        crate::js::to_lower(&s).ok_or_else(|| "a lower case the table cannot answer".to_string())
    };
    let strings = |v: Option<&toml::Value>| -> Result<Vec<toml::Value>, String> {
        match v {
            None => Ok(Vec::new()),
            Some(toml::Value::Arr(a)) => Ok(a.clone()),
            Some(_) => Err("not an array".into()),
        }
    };
    let regex = |v: &toml::Value| -> Result<Pat, String> {
        match v {
            toml::Value::Str(s) => Ok(go_to_js(s)),
            _ => Err("a regex that is not a string".into()),
        }
    };
    let global = doc.get("allowlist");
    let g_allow = strings(global.and_then(|g| g.get("regexes")))?.iter().map(regex).collect::<Result<Vec<_>, _>>()?;
    let g_stop = strings(global.and_then(|g| g.get("stopwords")))?.iter().map(lower).collect::<Result<Vec<_>, _>>()?;
    let mut rules = Vec::new();
    for r in strings(doc.get("rules"))? {
        let Some(src) = r.get("regex").filter(|v| v.truthy()) else { continue };
        let mut allow = g_allow.clone();
        let mut allow_match = Vec::new();
        let mut allow_line = Vec::new();
        let mut stop = g_stop.clone();
        let mut lists = strings(r.get("allowlists"))?;
        if let Some(one) = r.get("allowlist").filter(|v| v.truthy()) {
            lists.push(one.clone());
        }
        for a in lists {
            let into = match a.get("regexTarget") {
                Some(toml::Value::Str(t)) if t == "match" => &mut allow_match,
                Some(toml::Value::Str(t)) if t == "line" => &mut allow_line,
                _ => &mut allow,
            };
            for x in strings(a.get("regexes"))? {
                into.push(regex(&x)?);
            }
            for s in strings(a.get("stopwords"))? {
                stop.push(lower(&s)?);
            }
        }
        let id = match r.get("id") {
            Some(toml::Value::Str(s)) => s.clone(),
            _ => return Err("a rule without a string id".into()),
        };
        let mut re = regex(src)?;
        re.flags = canonical_flags(&format!("{}gd", re.flags)).replace(['g', 'd'], "");
        let number = |k: &str| match r.get(k) {
            Some(toml::Value::Num(n)) if *n != 0.0 && !n.is_nan() => Ok(Some(*n)),
            None | Some(toml::Value::Num(_)) => Ok(None),
            Some(_) => Err(format!("{k} is not a number")),
        };
        let group = match number("secretGroup")? {
            Some(g) if g.fract() == 0.0 && g > 0.0 => Some(g as usize),
            None => None,
            Some(_) => return Err("a secretGroup that is not a group".into()),
        };
        rules.push(Rule {
            id,
            re,
            keywords: strings(r.get("keywords"))?.iter().map(lower).collect::<Result<Vec<_>, _>>()?,
            entropy: number("entropy")?,
            group,
            allow,
            allow_match,
            allow_line,
            stop,
        });
    }
    Ok(rules)
}

/// The flags in the order RegExp's `flags` getter lists them.
pub fn canonical_flags(flags: &str) -> String {
    "dgimsuvy".chars().filter(|c| flags.contains(*c)).collect()
}

/// The TOML gitleaks writes its rules in, read into values as Bun.TOML
/// gives them: tables, arrays of tables, the four kinds of string, numbers,
/// booleans and arrays; comments. Anything else (inline tables, dates,
/// dotted keys on the left of `=`) is an error.
mod toml {
    #[derive(Clone, Debug, PartialEq)]
    pub enum Value {
        Str(String),
        Num(f64),
        Bool(bool),
        Arr(Vec<Value>),
        Table(Vec<(String, Value)>),
    }

    impl Value {
        pub fn get(&self, key: &str) -> Option<&Value> {
            match self {
                Value::Table(t) => t.iter().find(|(k, _)| k == key).map(|(_, v)| v),
                _ => None,
            }
        }

        fn get_mut(&mut self, key: &str) -> Option<&mut Value> {
            match self {
                Value::Table(t) => t.iter_mut().find(|(k, _)| k == key).map(|(_, v)| v),
                _ => None,
            }
        }

        /// JavaScript's truthiness of the value.
        pub fn truthy(&self) -> bool {
            match self {
                Value::Str(s) => !s.is_empty(),
                Value::Num(n) => *n != 0.0 && !n.is_nan(),
                Value::Bool(b) => *b,
                Value::Arr(_) | Value::Table(_) => true,
            }
        }

        fn insert(&mut self, key: String, v: Value) -> Result<(), String> {
            let Value::Table(t) = self else { return Err("not a table".into()) };
            if t.iter().any(|(k, _)| *k == key) {
                return Err(format!("{key} defined twice"));
            }
            t.push((key, v));
            Ok(())
        }
    }

    struct Reader<'a> {
        s: &'a [u8],
        text: &'a str,
        at: usize,
    }

    impl Reader<'_> {
        fn peek(&self) -> Option<u8> {
            self.s.get(self.at).copied()
        }

        fn starts(&self, p: &str) -> bool {
            self.s[self.at..].starts_with(p.as_bytes())
        }

        /// Spaces and tabs.
        fn blank(&mut self) {
            while matches!(self.peek(), Some(b' ' | b'\t')) {
                self.at += 1;
            }
        }

        /// Spaces, newlines and comments (inside an array).
        fn space(&mut self) {
            loop {
                match self.peek() {
                    Some(b' ' | b'\t' | b'\n' | b'\r') => self.at += 1,
                    Some(b'#') => self.comment(),
                    _ => return,
                }
            }
        }

        fn comment(&mut self) {
            while !matches!(self.peek(), None | Some(b'\n')) {
                self.at += 1;
            }
        }

        /// The rest of a line: blanks and a comment, then the newline.
        fn end_of_line(&mut self) -> Result<(), String> {
            self.blank();
            if self.peek() == Some(b'#') {
                self.comment();
            }
            match self.peek() {
                None => Ok(()),
                Some(b'\n') => {
                    self.at += 1;
                    Ok(())
                }
                Some(b'\r') if self.s.get(self.at + 1) == Some(&b'\n') => {
                    self.at += 2;
                    Ok(())
                }
                _ => Err(format!("unexpected text at byte {}", self.at)),
            }
        }

        fn bare_key(&mut self) -> Result<String, String> {
            let start = self.at;
            while matches!(self.peek(), Some(b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-')) {
                self.at += 1;
            }
            if start == self.at {
                return Err(format!("a key expected at byte {start}"));
            }
            Ok(self.text[start..self.at].to_string())
        }

        /// `a.b.c` in a table header.
        fn dotted(&mut self) -> Result<Vec<String>, String> {
            let mut keys = Vec::new();
            loop {
                self.blank();
                keys.push(self.bare_key()?);
                self.blank();
                if self.peek() != Some(b'.') {
                    return Ok(keys);
                }
                self.at += 1;
            }
        }

        fn value(&mut self) -> Result<Value, String> {
            if self.starts("'''") {
                return self.multi(b'\'');
            }
            if self.starts("\"\"\"") {
                return self.multi(b'"');
            }
            match self.peek() {
                Some(b'\'') => {
                    self.at += 1;
                    let start = self.at;
                    while !matches!(self.peek(), None | Some(b'\'' | b'\n')) {
                        self.at += 1;
                    }
                    if self.peek() != Some(b'\'') {
                        return Err("an unterminated string".into());
                    }
                    self.at += 1;
                    Ok(Value::Str(self.text[start..self.at - 1].to_string()))
                }
                Some(b'"') => {
                    self.at += 1;
                    let mut out = String::new();
                    loop {
                        match self.peek() {
                            None | Some(b'\n') => return Err("an unterminated string".into()),
                            Some(b'"') => {
                                self.at += 1;
                                return Ok(Value::Str(out));
                            }
                            Some(b'\\') => out.push(self.escape()?),
                            Some(_) => {
                                let c = self.text[self.at..].chars().next().ok_or("bad text")?;
                                out.push(c);
                                self.at += c.len_utf8();
                            }
                        }
                    }
                }
                Some(b'[') => {
                    self.at += 1;
                    let mut items = Vec::new();
                    loop {
                        self.space();
                        if self.peek() == Some(b']') {
                            self.at += 1;
                            return Ok(Value::Arr(items));
                        }
                        items.push(self.value()?);
                        self.space();
                        match self.peek() {
                            Some(b',') => self.at += 1,
                            Some(b']') => {}
                            _ => return Err(format!("`,` or `]` expected at byte {}", self.at)),
                        }
                    }
                }
                Some(b't') if self.starts("true") => {
                    self.at += 4;
                    Ok(Value::Bool(true))
                }
                Some(b'f') if self.starts("false") => {
                    self.at += 5;
                    Ok(Value::Bool(false))
                }
                Some(b'+' | b'-' | b'0'..=b'9') => {
                    let start = self.at;
                    while matches!(self.peek(), Some(b'+' | b'-' | b'0'..=b'9' | b'.' | b'e' | b'E' | b'_')) {
                        self.at += 1;
                    }
                    let t: String = self.text[start..self.at].chars().filter(|c| *c != '_').collect();
                    let plain = t.trim_start_matches(['+', '-']);
                    // A leading zero is TOML's only for 0 itself or a fraction.
                    if plain.len() > 1 && plain.starts_with('0') && !plain.starts_with("0.") && !plain.starts_with("0e") && !plain.starts_with("0E") {
                        return Err(format!("a number TOML does not take: {t}"));
                    }
                    t.parse::<f64>().map(Value::Num).map_err(|_| format!("not a number: {t}"))
                }
                _ => Err(format!("a value expected at byte {}", self.at)),
            }
        }

        /// `'''…'''` or `"""…"""`: a newline right after the opening is
        /// dropped; in the basic form escapes count and `\` at a line's end
        /// trims what follows.
        fn multi(&mut self, q: u8) -> Result<Value, String> {
            self.at += 3;
            if self.starts("\r\n") {
                self.at += 2;
            } else if self.peek() == Some(b'\n') {
                self.at += 1;
            }
            let mut out = String::new();
            loop {
                if self.s[self.at..].starts_with(&[q, q, q]) {
                    // Up to two more quotes belong to the string.
                    let mut n = 3;
                    while self.s.get(self.at + n) == Some(&q) && n < 5 {
                        n += 1;
                    }
                    for _ in 3..n {
                        out.push(q as char);
                    }
                    self.at += n;
                    return Ok(Value::Str(out));
                }
                match self.peek() {
                    None => return Err("an unterminated string".into()),
                    Some(b'\\') if q == b'"' => {
                        let rest = &self.text[self.at + 1..];
                        let ws = rest.len() - rest.trim_start_matches([' ', '\t']).len();
                        if rest[ws..].starts_with('\n') || rest[ws..].starts_with("\r\n") {
                            self.at += 1;
                            while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
                                self.at += 1;
                            }
                        } else {
                            out.push(self.escape()?);
                        }
                    }
                    Some(_) => {
                        let c = self.text[self.at..].chars().next().ok_or("bad text")?;
                        out.push(c);
                        self.at += c.len_utf8();
                    }
                }
            }
        }

        fn escape(&mut self) -> Result<char, String> {
            self.at += 1;
            let c = self.peek().ok_or("an unterminated escape")?;
            self.at += 1;
            Ok(match c {
                b'b' => '\u{8}',
                b't' => '\t',
                b'n' => '\n',
                b'f' => '\u{c}',
                b'r' => '\r',
                b'e' => '\u{1b}',
                b'"' => '"',
                b'\\' => '\\',
                b'u' | b'U' => {
                    let n = if c == b'u' { 4 } else { 8 };
                    let hex = self.text.get(self.at..self.at + n).ok_or("a short escape")?;
                    self.at += n;
                    let code = u32::from_str_radix(hex, 16).map_err(|_| "a bad escape")?;
                    char::from_u32(code).ok_or("a bad escape")?
                }
                _ => return Err(format!("an escape TOML does not have: \\{}", c as char)),
            })
        }
    }

    /// The document: a table.
    pub fn parse(text: &str) -> Result<Value, String> {
        let mut r = Reader { s: text.as_bytes(), text, at: 0 };
        let mut root = Value::Table(Vec::new());
        // Where `key = value` lines go: a path from the root, each step a key
        // and, for an array of tables, its last element.
        let mut current: Vec<String> = Vec::new();
        loop {
            r.space();
            let Some(c) = r.peek() else { break };
            if c == b'[' {
                let array = r.starts("[[");
                r.at += if array { 2 } else { 1 };
                let keys = r.dotted()?;
                if !r.starts(if array { "]]" } else { "]" }) {
                    return Err(format!("a table header that does not end at byte {}", r.at));
                }
                r.at += if array { 2 } else { 1 };
                r.end_of_line()?;
                // Walk to the parent, making tables on the way.
                let (last, parents) = keys.split_last().ok_or("an empty header")?;
                let mut t = &mut root;
                for k in parents {
                    if t.get(k).is_none() {
                        t.insert(k.clone(), Value::Table(Vec::new()))?;
                    }
                    t = match t.get_mut(k).ok_or("lost")? {
                        Value::Arr(a) => a.last_mut().ok_or("an empty array of tables")?,
                        v @ Value::Table(_) => v,
                        _ => return Err(format!("{k} is not a table")),
                    };
                }
                if array {
                    match t.get_mut(last) {
                        Some(Value::Arr(a)) => a.push(Value::Table(Vec::new())),
                        Some(_) => return Err(format!("{last} is not an array of tables")),
                        None => t.insert(last.clone(), Value::Arr(vec![Value::Table(Vec::new())]))?,
                    }
                } else if t.get(last).is_none() {
                    t.insert(last.clone(), Value::Table(Vec::new()))?;
                } else {
                    return Err(format!("{last} defined twice"));
                }
                current = keys;
                continue;
            }
            let key = r.bare_key()?;
            r.blank();
            if r.peek() != Some(b'=') {
                return Err(format!("`=` expected at byte {}", r.at));
            }
            r.at += 1;
            r.blank();
            let v = r.value()?;
            r.end_of_line()?;
            let mut t = &mut root;
            for k in &current {
                t = match t.get_mut(k).ok_or("lost")? {
                    Value::Arr(a) => a.last_mut().ok_or("an empty array of tables")?,
                    v => v,
                };
            }
            t.insert(key, v)?;
        }
        Ok(root)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn reads_the_toml_gitleaks_writes() {
            let doc = parse("# c\ntitle = \"a \\\"b\\\" \\u00e9\"\n[allowlist]\nregexes = [\n  '''x''', # c\n  'y',\n]\n[[rules]]\nid = \"r1\"\nentropy = 3.5\nsecretGroup = 1\nkeywords = [\"K\"]\n[[rules.allowlists]]\nregexTarget = \"match\"\n[[rules]]\nid = \"r2\"\nok = true\nmulti = '''\nline\none''''\n").unwrap();
            assert_eq!(doc.get("title"), Some(&Value::Str("a \"b\" é".into())));
            assert_eq!(doc.get("allowlist").and_then(|a| a.get("regexes")), Some(&Value::Arr(vec![Value::Str("x".into()), Value::Str("y".into())])));
            let Some(Value::Arr(rules)) = doc.get("rules") else { panic!("rules") };
            assert_eq!(rules.len(), 2);
            assert_eq!(rules[0].get("entropy"), Some(&Value::Num(3.5)));
            assert!(matches!(rules[0].get("allowlists"), Some(Value::Arr(a)) if a.len() == 1));
            assert_eq!(rules[1].get("multi"), Some(&Value::Str("line\none'".into())));
            assert!(parse("a = {b = 1}\n").is_err());
            assert!(parse("a = 1\na = 2\n").is_err());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    /// JavaScriptCore's EscapeRegExpPattern: what a RegExp's `source` says
    /// of the pattern it was made from.
    fn escape_pattern(p: &str) -> String {
        if p.is_empty() {
            return "(?:)".into();
        }
        let mut out = String::new();
        let (mut backslash, mut brackets) = (false, false);
        for c in p.chars() {
            if !backslash {
                if brackets {
                    brackets = c != ']';
                } else if c == '/' {
                    out.push('\\');
                } else if c == '[' {
                    brackets = true;
                }
            }
            match c {
                '\n' | '\r' | '\u{2028}' | '\u{2029}' => {
                    if !backslash {
                        out.push('\\');
                    }
                    out.push_str(match c {
                        '\n' => "n",
                        '\r' => "r",
                        '\u{2028}' => "u2028",
                        _ => "u2029",
                    });
                }
                c => out.push(c),
            }
            backslash = !backslash && c == '\\';
        }
        out
    }

    fn pats(p: &[Pat]) -> Value {
        Value::Array(p.iter().map(|p| json!([escape_pattern(&p.source), canonical_flags(&p.flags)])).collect())
    }

    /// The rules as tests/parity/redact-corpus.ts digests bun's.
    fn canonical(rules: &[Rule]) -> String {
        let list: Vec<Value> = rules
            .iter()
            .map(|r| {
                json!({
                    "id": r.id,
                    "source": escape_pattern(&r.re.source),
                    "flags": canonical_flags(&r.re.flags),
                    "keywords": r.keywords,
                    "entropy": r.entropy,
                    "group": r.group,
                    "allow": pats(&r.allow),
                    "allowMatch": pats(&r.allow_match),
                    "allowLine": pats(&r.allow_line),
                    "stop": r.stop,
                })
            })
            .collect();
        crate::js::stringify(&Value::Array(list))
    }

    #[test]
    fn rules_as_bun_builds_them() {
        let doc: Value = serde_json::from_str(include_str!("../../tests/parity/redact.json")).expect("redact.json");
        let rules = rules().expect("the package's TOML reads");
        assert!(rules.len() > 200);
        let text = canonical(rules);
        let digest = ring::digest::digest(&ring::digest::SHA256, text.as_bytes());
        let hex: String = digest.as_ref().iter().map(|b| format!("{b:02x}")).collect();
        if Some(hex.as_str()) != doc["rules_sha256"].as_str() {
            // For a diff against redact-corpus.ts rulesJson() under bun.
            let path = std::env::temp_dir().join("gitleaks-rules.rust.json");
            let _ = std::fs::write(&path, &text);
            panic!("the rules differ from bun's (redact.json rules_sha256); this side's are in {}", path.display());
        }
    }

    #[test]
    fn go_to_js_as_redact_ts() {
        // What bun gives for ts/redact.ts goToJs.
        for (go, source, flags) in [
            ("(?i)abc", "abc", "i"),
            ("(?i)(?s)(?i)x", "x", "is"),
            ("(a(?i)b)c", "(a(?i:b))c", ""),
            ("(?:\"(?i)a|'(?i)b)", "(?:\"(?i:a)|(?i:'(?i:b)))", ""),
            ("(?si)a", "a", "si"),
            ("a\\", "a\\", ""),
            ("(?P<x>[[:alnum:]]+)\\z", "(?<x>[A-Za-z0-9]+)$", ""),
            ("[]a(?i)]x", "[]a(?i)]x", ""),
            ("a(?i)b|c", "a(?i:b)|(?i:c)", ""),
            ("[\\]]|(?i)\\(", "[\\]]|(?i:\\()", ""),
            ("x[", "x[", ""),
        ] {
            assert_eq!(go_to_js(go), pat(source, flags), "{go}");
        }
    }
}
