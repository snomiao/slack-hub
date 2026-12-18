//! ts/locales.ts: the language packs. `locales/<lang>.json` in the package
//! (found through `js_fallback::package_root`), overridden key by key by the
//! nearest `.slack-hub/locales/<lang>.json`. They are read when asked for, on
//! purpose: a pack is edited in place and takes effect on the next command
//! (and, through `Packs::stamp`, on the next look of a long `--wait` or
//! `--watch`), as the TypeScript re-reads a pack whose mtime changed.
//!
//! A binary installed without its package's `locales/` (the standalone
//! binary, or a package that ships only the binary) reads the en and ja packs
//! it was built with, the ones the package ships; overrides are read as ever.
//!
//! A pack whose shape the TypeScript would trip over in its runtime (a
//! `choice_patterns` or `locale_prefixes` that cannot be iterated) is read as
//! though that entry were not there, as a pack that is not JSON is.

use crate::config::{Config, HandBack};
use crate::jsre::Re;
use crate::{js, settings};
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};

/// The packs the package ships, built into the binary.
const EMBEDDED: [(&str, &str); 2] = [("en", include_str!("../../locales/en.json")), ("ja", include_str!("../../locales/ja.json"))];

/// One pack, as JSON.parse read it (only when `lang` is a string).
#[derive(Clone, Debug, PartialEq)]
pub struct Pack(pub Map<String, Value>);

impl Pack {
    fn choice_patterns(&self) -> Option<&Value> {
        self.0.get("choice_patterns").filter(|v| !v.is_null())
    }
}

/// readPack's parse: `undefined` when not JSON or without a string `lang`.
fn parse_pack(text: &str) -> Option<Pack> {
    match serde_json::from_str::<Value>(text).ok()? {
        Value::Object(m) if m.get("lang").is_some_and(Value::is_string) => Some(Pack(m)),
        _ => None,
    }
}

/// readPack: `undefined` when the file is missing, unreadable, not JSON, or
/// has no string `lang`.
fn read_pack(path: &Path) -> Option<Pack> {
    let bytes = std::fs::read(path).ok()?;
    parse_pack(&String::from_utf8(bytes).ok()?)
}

/// `statSync(path).mtimeMs`, `None` when there is no such file.
fn mtime(path: &Path) -> Option<f64> {
    std::fs::metadata(path).ok().and_then(|m| crate::scope::mtime_ms(&m))
}

/// `for (const x of v)`: an array's elements, a string's characters (by
/// code point); `None` for what is not iterable.
fn iterate(v: &Value) -> Option<Vec<Value>> {
    match v {
        Value::Array(a) => Some(a.clone()),
        Value::String(s) => Some(s.chars().map(|c| Value::String(c.to_string())).collect()),
        _ => None,
    }
}

/// Where the packs are.
#[derive(Clone, Debug)]
pub struct Packs {
    /// The package's `locales/`; `None` reads the built-in packs.
    package: Option<PathBuf>,
    over: Option<PathBuf>,
}

impl Packs {
    /// PACKAGE_DIR and overrideDir(): the package's `locales/` (the built-in
    /// packs for a binary without one) and the nearest scope's, not the
    /// global's.
    pub fn new(cfg: &Config) -> Result<Packs, HandBack> {
        let package = crate::js_fallback::package_root().map(|r| r.join("locales")).filter(|d| d.is_dir());
        // Only a path this port cannot read as text comes back here (settings.rs).
        let scope = settings::find_scope(cfg).map_err(|_| HandBack)?;
        let over = (!scope.global).then(|| PathBuf::from(settings::join(&scope.dir, "locales")));
        Ok(Packs { package, over })
    }

    /// The packs of a package directory and an override directory, as given.
    #[cfg(test)]
    pub fn at(package: Option<PathBuf>, over: Option<PathBuf>) -> Packs {
        Packs { package, over }
    }

    /// The package's pack for `lang`.
    fn base(&self, lang: &str) -> Option<Pack> {
        match &self.package {
            Some(d) => read_pack(&d.join(format!("{lang}.json"))),
            None => EMBEDDED.iter().find(|(l, _)| *l == lang).and_then(|(_, text)| parse_pack(text)),
        }
    }

    /// The mtimes of the files `lang`'s pack is read from: what changes when
    /// one of them is edited, made or removed.
    pub fn stamp(&self, langs: &[&str]) -> Vec<Option<f64>> {
        let mut out = Vec::new();
        for lang in langs {
            let file = format!("{lang}.json");
            for d in [&self.package, &self.over].into_iter().flatten() {
                out.push(mtime(&d.join(&file)));
            }
        }
        out
    }

    /// packLangs: every language with a pack, sorted.
    pub fn langs(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        if self.package.is_none() {
            out.extend(EMBEDDED.iter().map(|(l, _)| l.to_string()));
        }
        for d in [&self.package, &self.over].into_iter().flatten() {
            let Ok(entries) = std::fs::read_dir(d) else { continue };
            for e in entries.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                if let Some(lang) = name.strip_suffix(".json") {
                    if !out.iter().any(|l| l == lang) {
                        out.push(lang.to_string());
                    }
                }
            }
        }
        out.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
        out
    }

    /// pack(lang): the package's, with the override's keys on top (`ask`
    /// merged key by key, `choice_patterns` the override's when it has them).
    pub fn pack(&self, lang: &str) -> Option<Pack> {
        let base = self.base(lang);
        let over = self.over.as_ref().and_then(|d| read_pack(&d.join(format!("{lang}.json"))));
        let Some(over) = over else { return base };
        let Some(base) = base else { return Some(over) };
        let mut merged = base.0.clone();
        for (k, v) in &over.0 {
            merged.insert(k.clone(), v.clone());
        }
        let mut ask = Map::new();
        for p in [&base, &over] {
            // `{ ...base.ask, ...over.ask }`: an object's entries, a string's
            // characters by index; anything else spreads nothing.
            match p.0.get("ask") {
                Some(Value::Object(a)) => {
                    for (k, v) in a {
                        ask.insert(k.clone(), v.clone());
                    }
                }
                Some(Value::String(s)) => {
                    for (i, u) in s.encode_utf16().enumerate() {
                        ask.insert(i.to_string(), Value::String(String::from_utf16_lossy(&[u])));
                    }
                }
                Some(Value::Array(a)) => {
                    for (i, v) in a.iter().enumerate() {
                        ask.insert(i.to_string(), v.clone());
                    }
                }
                _ => {}
            }
        }
        merged.insert("ask".into(), Value::Object(ask));
        let patterns = over.choice_patterns().or(base.choice_patterns()).cloned().unwrap_or(Value::Array(Vec::new()));
        merged.insert("choice_patterns".into(), patterns);
        Some(Pack(merged))
    }

    /// choicePatterns: every pack's patterns compiled with flags `iu`, a
    /// pattern that does not compile skipped. Never `Err`.
    pub fn choice_patterns(&self) -> Result<Vec<(String, Re)>, HandBack> {
        let mut out = Vec::new();
        for l in self.langs() {
            let Some(p) = self.pack(&l) else { continue };
            // `for (const src of …)`: an array's elements, a string's
            // characters. What cannot be iterated (a TypeError in the
            // TypeScript) is skipped, as a broken pattern is.
            let Some(srcs) = p.choice_patterns().and_then(iterate) else { continue };
            // `new RegExp(src, "iu")` takes String(src).
            for src in srcs {
                if let Ok(re) = Re::new(&js::to_string(Some(&src)), "iu") {
                    out.push((l.clone(), re));
                }
            }
        }
        Ok(out)
    }

    /// The pack's `ask.<key>` (or `<key> (WIRE)`), else English's, before
    /// its placeholders are filled. `Err` is what the TypeScript throws: its
    /// "language pack <lang>: no ask.<key>", or for an entry that is not a
    /// string (which has no `.replace`) the plain words of this port. A
    /// `null` entry counts as missing, as `??` has it.
    pub fn ask_raw(&self, lang: &str, key: &str) -> Result<String, String> {
        let lookup = |p: Option<Pack>| -> Option<Value> {
            let ask = p?.0.get("ask")?.as_object()?.clone();
            let present = |k: &str| ask.get(k).filter(|v| !v.is_null()).cloned();
            present(key).or_else(|| present(&format!("{key} (WIRE)")))
        };
        match lookup(self.pack(lang)).or_else(|| lookup(self.pack("en"))) {
            None => Err(format!("language pack {lang}: no ask.{key}")),
            Some(Value::String(s)) => Ok(s),
            Some(_) => Err(format!("language pack {lang}: ask.{key} is not a string")),
        }
    }

    /// askString(lang, key, vars): the pack's `ask.<key>` (or `<key> (WIRE)`),
    /// else English's, with `{name}` placeholders filled.
    #[allow(dead_code)]
    pub fn ask_string(&self, lang: &str, key: &str, vars: &[(&str, String)]) -> Result<String, String> {
        Ok(fill(&self.ask_raw(lang, key)?, vars))
    }

    /// langOfLocale: the pack whose `locale_prefixes` (default: its name) the
    /// locale names, case-insensitively, whole or followed by `_ . - @`.
    /// Prefixes that cannot be iterated, and entries that are not strings
    /// (TypeErrors in the TypeScript), are passed over.
    #[allow(dead_code)]
    pub fn lang_of_locale(&self, locale: Option<&str>) -> Option<String> {
        let v = crate::js::to_lower(locale.unwrap_or("")).unwrap_or_else(|| locale.unwrap_or("").to_lowercase());
        if v.is_empty() {
            return None;
        }
        for l in self.langs() {
            let prefixes = match self.pack(&l).and_then(|p| p.0.get("locale_prefixes").cloned()) {
                None | Some(Value::Null) => vec![Value::String(l.clone())],
                Some(p) => iterate(&p).unwrap_or_default(),
            };
            for p in prefixes {
                let Value::String(p) = p else { continue };
                let q = crate::js::to_lower(&p).unwrap_or_else(|| p.to_lowercase());
                if v == q || (v.starts_with(&q) && v[q.len()..].starts_with(['_', '.', '-', '@'])) {
                    return Some(l);
                }
            }
        }
        None
    }
}

/// What `k in vars` also finds on a plain object: Object.prototype's own
/// properties, and what `String(vars[k])` gives for each in bun.
const PROTOTYPE_KEYS: [(&str, &str); 12] = [
    ("constructor", "function Object() { [native code] }"),
    ("__defineGetter__", "function __defineGetter__() { [native code] }"),
    ("__defineSetter__", "function __defineSetter__() { [native code] }"),
    ("hasOwnProperty", "function hasOwnProperty() { [native code] }"),
    ("__lookupGetter__", "function __lookupGetter__() { [native code] }"),
    ("__lookupSetter__", "function __lookupSetter__() { [native code] }"),
    ("isPrototypeOf", "function isPrototypeOf() { [native code] }"),
    ("propertyIsEnumerable", "function propertyIsEnumerable() { [native code] }"),
    ("toString", "function toString() { [native code] }"),
    ("valueOf", "function valueOf() { [native code] }"),
    ("__proto__", "[object Object]"),
    ("toLocaleString", "function toLocaleString() { [native code] }"),
];

/// askString's `raw.replace(/\{(\w+)\}/g, (m, k) => k in vars ? String(vars[k]) : m)`.
pub fn fill(raw: &str, vars: &[(&str, String)]) -> String {
    let mut out = String::new();
    let mut rest = raw;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let n = after.bytes().take_while(|b| b.is_ascii_alphanumeric() || *b == b'_').count();
        if n > 0 && after.as_bytes().get(n) == Some(&b'}') {
            let name = &after[..n];
            match vars.iter().find(|(k, _)| *k == name) {
                Some((_, v)) => out.push_str(v),
                None => match PROTOTYPE_KEYS.iter().find(|(k, _)| *k == name) {
                    Some((_, text)) => out.push_str(text),
                    None => out.push_str(&rest[open..open + n + 2]),
                },
            }
            rest = &after[n + 1..];
        } else {
            out.push('{');
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packs(dir: &Path, over: Option<&Path>) -> Packs {
        Packs { package: Some(dir.to_path_buf()), over: over.map(Path::to_path_buf) }
    }

    #[test]
    fn merged_and_compiled() {
        let base = std::env::temp_dir().join(format!("slack-locales-test-{}", std::process::id()));
        let pkg = base.join("pkg");
        let over = base.join("over");
        std::fs::create_dir_all(&pkg).unwrap();
        std::fs::create_dir_all(&over).unwrap();
        std::fs::write(pkg.join("en.json"), r#"{"lang":"en","ask":{"a":"A {n} {x}","b (WIRE)":"B"},"choice_patterns":["\\(yes/no\\)\\s*\\?$","("]}"#).unwrap();
        std::fs::write(pkg.join("ja.json"), r#"{"lang":"ja","locale_prefixes":["ja"],"choice_patterns":["どちら"]}"#).unwrap();
        std::fs::write(over.join("ja.json"), r#"{"lang":"ja","choice_patterns":["どっち"]}"#).unwrap();
        std::fs::write(over.join("xx.json"), "not json").unwrap();
        let p = packs(&pkg, Some(&over));
        assert_eq!(p.langs(), vec!["en", "ja", "xx"]);
        let pats = p.choice_patterns().unwrap();
        assert_eq!(pats.iter().map(|(l, _)| l.as_str()).collect::<Vec<_>>(), vec!["en", "ja"]);
        assert!(pats[0].1.test("Ship it (YES/no) ?"));
        assert!(pats[1].1.test("どっち"));
        assert_eq!(p.ask_string("ja", "a", &[("n", "1".into())]), Ok("A 1 {x}".into()));
        assert_eq!(p.ask_string("en", "b", &[]), Ok("B".into()));
        assert_eq!(p.ask_string("en", "zz", &[]), Err("language pack en: no ask.zz".into()));
        assert_eq!(p.ask_string("en", "a", &[("x", "y".into())]), Ok("A {n} y".into()));
        assert_eq!(p.lang_of_locale(Some("ja_JP.UTF-8")), Some("ja".into()));
        assert_eq!(p.lang_of_locale(Some("jaa")), None);
        std::fs::write(over.join("ja.json"), r#"{"lang":"ja","choice_patterns":"xy"}"#).unwrap();
        assert_eq!(p.choice_patterns().unwrap().len(), 3);
        std::fs::write(over.join("ja.json"), r#"{"lang":"ja","choice_patterns":{"a":1}}"#).unwrap();
        // Not iterable: passed over, the package's English ones kept.
        assert_eq!(p.choice_patterns().unwrap().len(), 1);
        std::fs::write(over.join("ja.json"), r#"{"lang":"ja","locale_prefixes":{"a":1},"ask":{"a":5}}"#).unwrap();
        assert_eq!(p.lang_of_locale(Some("ja")), None);
        assert_eq!(p.ask_raw("ja", "a"), Err("language pack ja: ask.a is not a string".into()));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn built_in_packs_are_the_shipped_ones() {
        let p = Packs { package: None, over: None };
        assert_eq!(p.langs(), vec!["en", "ja"]);
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join("locales");
        let shipped = packs(&dir, None);
        assert_eq!(p.pack("en"), shipped.pack("en"));
        assert_eq!(p.pack("ja"), shipped.pack("ja"));
        assert_eq!(p.pack("xx"), None);
        assert!(p.ask_raw("ja", "howReply").is_ok());
    }

    #[test]
    fn placeholders_on_the_prototype() {
        assert_eq!(fill("{toString}|{__proto__}|{nope}|{n}", &[("n", "5".into())]), "function toString() { [native code] }|[object Object]|{nope}|5");
        assert_eq!(fill("{a b} {} {x", &[]), "{a b} {} {x");
    }
}
