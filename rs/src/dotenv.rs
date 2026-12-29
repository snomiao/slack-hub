//! The dotenv files, both kinds.
//!
//! bun loads `.env` files from the working directory before any script runs,
//! with its own parser: by NODE_ENV, highest precedence first,
//!
//!   production: .env.production.local, .env.local, .env.production, .env
//!   test:       .env.test.local, .env.test, .env
//!   otherwise:  .env.development.local, .env.local, .env.development, .env
//!
//! A key the environment (or a file before it) already has keeps its value.
//! `bun_env` is bun 1.4's own parser, ported: every form bun reads is read
//! here the same way (tests/parity/dotenv.json holds bun's answers).
//!
//! Then ts/cli.ts loadDotenvFiles reads its own list with a simpler parser
//! (`cli_line`), and ts/profiles.ts readEnvFile reads env files with the same
//! one.

use crate::js;
use std::collections::HashMap;
use std::path::Path;

/// The files bun loads from the working directory, highest precedence first.
pub fn bun_files(mode: Option<&str>) -> &'static [&'static str] {
    match mode {
        Some("production") => &[".env.production.local", ".env.local", ".env.production", ".env"],
        Some("test") => &[".env.test.local", ".env.test", ".env"],
        _ => &[".env.development.local", ".env.local", ".env.development", ".env"],
    }
}

/// bun's environment map (src/dotenv/env_loader.rs `Map`): insertion order,
/// one value per key.
struct Map {
    entries: Vec<(Vec<u8>, Vec<u8>)>,
    index: HashMap<Vec<u8>, usize>,
    /// The entries whose value is not as written in the file: a `$` in it
    /// was expanded.
    expanded: Vec<usize>,
}

impl Map {
    fn get(&self, key: &[u8]) -> Option<&[u8]> {
        self.index.get(key).map(|&i| self.entries[i].1.as_slice())
    }

    fn put(&mut self, key: &[u8], value: Vec<u8>) {
        match self.index.get(key) {
            Some(&i) => self.entries[i].1 = value,
            None => {
                self.index.insert(key.to_vec(), self.entries.len());
                self.entries.push((key.to_vec(), value));
            }
        }
    }
}

// Input is UTF-8, so this set is ASCII-only (bun's WHITESPACE_CHARS).
const WHITESPACE: &[u8] = b"\t\x0B\x0C \n\r";

fn is_space(b: u8) -> bool {
    WHITESPACE.contains(&b)
}

/// bun 1.4's dotenv `Parser` (src/dotenv/env_loader.rs), byte for byte: keys
/// of `[A-Za-z0-9_.-]`, `export`, `=` or `: `, the three quotes (a value may
/// span lines), `#` comments, then `$NAME`, `${NAME}` and `${NAME:-default}`
/// expanded once the whole file is read.
struct Parser<'a> {
    pos: usize,
    src: &'a [u8],
}

impl<'a> Parser<'a> {
    fn skip_line(&mut self) {
        match self.src[self.pos..].iter().position(|&b| b == b'\n' || b == b'\r') {
            Some(i) => self.pos += i + 1,
            None => self.pos = self.src.len(),
        }
    }

    fn skip_whitespaces(&mut self) {
        while self.pos < self.src.len() && is_space(self.src[self.pos]) {
            self.pos += 1;
        }
    }

    fn parse_key(&mut self, check_export: bool) -> Option<&'a [u8]> {
        if check_export {
            self.skip_whitespaces();
        }
        let start = self.pos;
        let mut end = start;
        while end < self.src.len() && matches!(self.src[end], b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'_' | b'-' | b'.') {
            end += 1;
        }
        if end < self.src.len() && start < end {
            self.pos = end;
            self.skip_whitespaces();
            if self.pos < self.src.len() {
                if check_export && end < self.pos && &self.src[start..end] == b"export" {
                    if let Some(key) = self.parse_key(false) {
                        return Some(key);
                    }
                }
                match self.src[self.pos] {
                    b'=' => {
                        self.pos += 1;
                        return Some(&self.src[start..end]);
                    }
                    b':' if self.src.get(self.pos + 1).is_some_and(|&b| is_space(b)) => {
                        self.pos += 2;
                        return Some(&self.src[start..end]);
                    }
                    _ => {}
                }
            }
        }
        self.pos = start;
        None
    }

    /// The value between `quote`s, the quotes kept; `None` when it never ends.
    fn parse_quoted(&mut self, quote: u8) -> Option<Vec<u8>> {
        let start = self.pos;
        let mut end = start + 1;
        while end < self.src.len() {
            match self.src[end] {
                b'\\' => end += 1,
                q if q == quote => {
                    end += 1;
                    // The first unescaped closing quote ends the value; the
                    // rest of its line is dropped.
                    self.pos = end;
                    self.skip_line();
                    let mut out = Vec::new();
                    let mut i = start;
                    while i < end {
                        match self.src[i] {
                            b'\\' if quote == b'"' => {
                                match self.src[i + 1] {
                                    b'n' => out.push(b'\n'),
                                    b'r' => out.push(b'\r'),
                                    _ => out.extend_from_slice(&self.src[i..i + 2]),
                                }
                                i += 2;
                            }
                            b'\\' => {
                                out.push(b'\\');
                                i += 1;
                            }
                            b'\r' => {
                                i += 1;
                                if i >= end || self.src[i] != b'\n' {
                                    out.push(b'\n');
                                }
                            }
                            c => {
                                out.push(c);
                                i += 1;
                            }
                        }
                    }
                    return Some(out);
                }
                _ => {}
            }
            end += 1;
        }
        None
    }

    fn parse_value(&mut self) -> Vec<u8> {
        let start = self.pos;
        self.skip_whitespaces();
        if self.pos >= self.src.len() {
            return Vec::new();
        }
        let quote = self.src[self.pos];
        if matches!(quote, b'`' | b'"' | b'\'') {
            if let Some(v) = self.parse_quoted(quote) {
                return v[1..v.len() - 1].to_vec();
            }
        }
        let mut end = start;
        while end < self.src.len() && !matches!(self.src[end], b'#' | b'\r' | b'\n') {
            end += 1;
        }
        self.pos = end;
        let mut v = &self.src[start..end];
        while let [first, rest @ ..] = v {
            if !is_space(*first) {
                break;
            }
            v = rest;
        }
        while let [rest @ .., last] = v {
            if !is_space(*last) {
                break;
            }
            v = rest;
        }
        v.to_vec()
    }

    /// `$NAME`, `${NAME}` and `${NAME:-default}`, left to right; `\$` is a
    /// `$`. `None` when nothing was expanded (the value stays as it is).
    fn expand(map: &Map, value: &[u8]) -> Option<Vec<u8>> {
        if value.len() < 2 {
            return None;
        }
        let mut out = Vec::new();
        Parser::expand_into(map, value, &mut out, 0).then_some(out)
    }

    fn expand_into(map: &Map, value: &[u8], out: &mut Vec<u8>, depth: u8) -> bool {
        fn is_ident(b: u8) -> bool {
            matches!(b, b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'_')
        }
        let mut pos = 0;
        let mut changed = false;
        while pos < value.len() {
            let b = value[pos];
            if b == b'\\' && value.get(pos + 1) == Some(&b'$') {
                out.push(b'$');
                pos += 2;
                changed = true;
                continue;
            }
            if b != b'$' || pos + 1 >= value.len() {
                out.push(b);
                pos += 1;
                continue;
            }
            let next = value[pos + 1];
            if next == b'{' {
                let inner_start = pos + 2;
                let close = {
                    let (mut i, mut nest) = (inner_start, 1usize);
                    loop {
                        if i >= value.len() {
                            break None;
                        }
                        match value[i] {
                            b'\\' if i + 1 < value.len() => i += 2,
                            b'$' if value.get(i + 1) == Some(&b'{') => {
                                nest += 1;
                                i += 2;
                            }
                            b'}' => {
                                nest -= 1;
                                if nest == 0 {
                                    break Some(i);
                                }
                                i += 1;
                            }
                            _ => i += 1,
                        }
                    }
                };
                let Some(close) = close else {
                    out.extend_from_slice(&value[pos..]);
                    pos = value.len();
                    continue;
                };
                changed = true;
                let inner = &value[inner_start..close];
                let key_end = inner.iter().position(|&c| !is_ident(c)).unwrap_or(inner.len());
                let (key, rest) = inner.split_at(key_end);
                if rest.is_empty() {
                    if let Some(v) = map.get(key) {
                        out.extend_from_slice(v);
                    }
                } else if let Some(default) = rest.strip_prefix(b":-") {
                    if let Some(v) = map.get(key) {
                        out.extend_from_slice(v);
                    } else if depth < 200 {
                        Parser::expand_into(map, default, out, depth + 1);
                    } else {
                        out.extend_from_slice(default);
                    }
                } else {
                    out.extend_from_slice(&value[pos..=close]);
                }
                pos = close + 1;
                continue;
            }
            if is_ident(next) {
                changed = true;
                let key_start = pos + 1;
                let mut k = key_start;
                while k < value.len() && is_ident(value[k]) {
                    k += 1;
                }
                if let Some(v) = map.get(&value[key_start..k]) {
                    out.extend_from_slice(v);
                }
                pos = k;
                continue;
            }
            out.push(b'$');
            pos += 1;
        }
        changed
    }

    /// One file into `map`: a key the map had before this file keeps its
    /// value; within the file the last one wins. Then this file's values are
    /// expanded, in order, against the map as it is by then.
    fn parse_file(src: &[u8], map: &mut Map) {
        let src = src.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(src);
        let mut p = Parser { pos: 0, src };
        let count = map.entries.len();
        while p.pos < p.src.len() {
            let Some(key) = p.parse_key(true) else {
                p.skip_line();
                continue;
            };
            let value = p.parse_value();
            if map.index.get(key).is_some_and(|&i| i < count) {
                continue;
            }
            map.put(key, value);
        }
        for i in count..map.entries.len() {
            if let Some(expanded) = Parser::expand(map, &map.entries[i].1) {
                map.entries[i].1 = expanded;
                map.expanded.push(i);
            }
        }
    }
}

/// What bun adds to the environment from the working directory's .env files,
/// as bun 1.4 reads them. `start` is the environment bun started with. A file
/// that is not a regular one (a directory, a socket) is skipped; one bun
/// cannot read is reported as bun reports it, and skipped.
#[cfg(test)]
pub fn bun_env(cwd: &Path, start: &[(String, String)]) -> Vec<(String, String)> {
    bun_env_by_file(cwd, start).into_iter().map(|v| (v.key, v.value)).collect()
}

/// One variable of a .env file, as bun reads it.
pub struct Added {
    pub key: String,
    pub value: String,
    /// The name of the file it came from.
    pub file: &'static str,
    /// Whether the value stands in the file as it is; not so when it was put
    /// together from other variables (`$NAME`).
    pub literal: bool,
}

/// `bun_env`, each variable with where it came from.
pub fn bun_env_by_file(cwd: &Path, start: &[(String, String)]) -> Vec<Added> {
    let mut map = Map { entries: Vec::new(), index: HashMap::new(), expanded: Vec::new() };
    for (k, v) in start {
        if !k.is_empty() {
            map.put(k.as_bytes(), v.as_bytes().to_vec());
        }
    }
    let first = map.entries.len();
    // Up to which entry each file added: (the count after it, its name).
    let mut added: Vec<(usize, &'static str)> = Vec::new();
    let var = |name: &str| start.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str());
    for name in bun_files(var("BUN_ENV").or_else(|| var("NODE_ENV"))) {
        let path = cwd.join(name);
        match std::fs::metadata(&path) {
            Ok(m) if m.is_file() => {}
            _ => continue,
        }
        match std::fs::read(&path) {
            Ok(bytes) if bytes.is_empty() => {}
            Ok(bytes) => Parser::parse_file(&bytes, &mut map),
            Err(e) => {
                let name_of = match e.kind() {
                    std::io::ErrorKind::PermissionDenied => "EACCES",
                    _ => "EIO",
                };
                crate::out::err(&format!("{name_of} error loading {name} file"));
            }
        }
        added.push((map.entries.len(), name));
    }
    map.entries
        .iter()
        .enumerate()
        .skip(first)
        .map(|(i, (k, v))| {
            let file = added.iter().find(|(count, _)| i < *count).map_or(".env", |(_, name)| *name);
            Added {
                key: String::from_utf8_lossy(k).into_owned(),
                value: String::from_utf8_lossy(v).into_owned(),
                file,
                literal: !map.expanded.contains(&i),
            }
        })
        .collect()
}

/// KEY=value lines as ts/cli.ts loadDotenv and ts/profiles.ts parseEnvVars
/// split them; `None` for a line they skip.
pub fn cli_line(raw: &str) -> Option<(&str, &str)> {
    let line = js::trim(raw);
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    let eq = line.find('=')?;
    let key = js::trim(&line[..eq]);
    let mut val = js::trim(&line[eq + 1..]);
    if (val.starts_with('"') && val.ends_with('"')) || (val.starts_with('\'') && val.ends_with('\'')) {
        val = if val.len() >= 2 { &val[1..val.len() - 1] } else { "" };
    }
    Some((key, val))
}

/// ts/identity.ts readEnvFile's line: `/^\s*(?:export\s+)?([A-Za-z_][A-Za-z0-9_]*)\s*=\s*(.*?)\s*$/`,
/// then one pair of matching quotes off the value.
pub fn identity_line(line: &str) -> Option<(String, String)> {
    fn is_key_start(c: char) -> bool {
        c.is_ascii_alphabetic() || c == '_'
    }
    fn is_key_char(c: char) -> bool {
        c.is_ascii_alphanumeric() || c == '_'
    }
    fn key_value(s: &str) -> Option<(String, String)> {
        let key_len = s.find(|c: char| !is_key_char(c)).unwrap_or(s.len());
        let key = &s[..key_len];
        if !key.starts_with(is_key_start) {
            return None;
        }
        let rest = s[key_len..].trim_start_matches(js::is_space).strip_prefix('=')?;
        let v = js::trim(rest);
        // `.` matches no line terminator.
        if v.contains(['\r', '\u{2028}', '\u{2029}']) {
            return None;
        }
        let mut cs = v.chars();
        let (first, last) = (cs.next(), cs.next_back());
        let v = match (first, last) {
            (Some(q @ ('"' | '\'')), Some(l)) if l == q => &v[1..v.len() - 1],
            _ => v,
        };
        Some((key.to_string(), v.to_string()))
    }
    let s = line.trim_start_matches(js::is_space);
    if let Some(rest) = s.strip_prefix("export") {
        let after = rest.trim_start_matches(js::is_space);
        if after.len() < rest.len() {
            if let Some(kv) = key_value(after) {
                return Some(kv);
            }
        }
    }
    key_value(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every record of tests/parity/dotenv.json: what bun 1.4 added to the
    /// environment for those files (tests/parity/dotenv-corpus.ts).
    #[test]
    fn reads_as_bun_reads() {
        let doc: serde_json::Value = serde_json::from_str(include_str!("../../tests/parity/dotenv.json")).expect("dotenv.json");
        let records = doc["records"].as_array().expect("records");
        assert!(records.len() > 20);
        for (n, r) in records.iter().enumerate() {
            let dir = std::env::temp_dir().join(format!("slack-dotenv-test-{}-{n}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            for (name, text) in r["files"].as_object().unwrap() {
                match name.strip_suffix('/') {
                    Some(d) => std::fs::create_dir_all(dir.join(d)).unwrap(),
                    None => std::fs::write(dir.join(name), text.as_str().unwrap()).unwrap(),
                }
            }
            let start: Vec<(String, String)> = r["env"].as_object().map_or_else(Vec::new, |e| e.iter().map(|(k, v)| (k.clone(), v.as_str().unwrap().to_string())).collect());
            let mut got = bun_env(&dir, &start);
            got.sort();
            let mut want: Vec<(String, String)> = r["added"].as_object().unwrap().iter().map(|(k, v)| (k.clone(), v.as_str().unwrap().to_string())).collect();
            want.sort();
            std::fs::remove_dir_all(&dir).unwrap();
            assert_eq!(got, want, "record {n}: {}", r["files"]);
        }
    }

    #[test]
    fn identity_lines() {
        assert_eq!(identity_line("  export  SLACK_BOT_TOKEN = 'xoxb-1'  "), Some(("SLACK_BOT_TOKEN".into(), "xoxb-1".into())));
        assert_eq!(identity_line("export=1"), Some(("export".into(), "1".into())));
        assert_eq!(identity_line("export =1"), Some(("export".into(), "1".into())));
        assert_eq!(identity_line("A=\"x\"\r"), Some(("A".into(), "x".into())));
        assert_eq!(identity_line("A=x\ry"), None);
        assert_eq!(identity_line("A='x\""), Some(("A".into(), "'x\"".into())));
        assert_eq!(identity_line("A='"), Some(("A".into(), "'".into())));
        assert_eq!(identity_line("1A=x"), None);
        assert_eq!(identity_line("# A=x"), None);
    }
}
