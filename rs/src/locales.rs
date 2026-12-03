//! ts/locales.ts: the language packs. `locales/<lang>.json` in the package
//! (found through `js_fallback::package_root`), overridden key by key by the
//! nearest `.slack-hub/locales/<lang>.json`. They are read when asked for, on
//! purpose: a pack is edited in place and takes effect on the next command,
//! so nothing of them is compiled into the binary.
//!
//! A pack whose shape the TypeScript would trip over in its runtime's words
//! (a `choice_patterns` that cannot be iterated, an `ask` entry that is not a
//! string) is `HandBack`.

use crate::config::{Config, HandBack};
use crate::jsre::Re;
use crate::{js, settings};
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};

/// One pack, as JSON.parse read it (only when `lang` is a string).
#[derive(Clone, Debug, PartialEq)]
pub struct Pack(pub Map<String, Value>);

impl Pack {
    fn choice_patterns(&self) -> Option<&Value> {
        self.0.get("choice_patterns").filter(|v| !v.is_null())
    }
}

/// readPack: `undefined` when the file is missing, unreadable, not JSON, or
/// has no string `lang`.
fn read_pack(path: &Path) -> Option<Pack> {
    let bytes = std::fs::read(path).ok()?;
    let text = String::from_utf8(bytes).ok()?;
    match serde_json::from_str::<Value>(&text).ok()? {
        Value::Object(m) if m.get("lang").is_some_and(Value::is_string) => Some(Pack(m)),
        _ => None,
    }
}

/// Where the packs are.
pub struct Packs {
    package: Option<PathBuf>,
    over: Option<PathBuf>,
}

impl Packs {
    /// PACKAGE_DIR and overrideDir(): the package's `locales/` (none for a
    /// binary without its package) and the nearest scope's, not the global's.
    pub fn new(cfg: &Config) -> Result<Packs, HandBack> {
        let package = crate::js_fallback::package_root().map(|r| r.join("locales"));
        let scope = settings::find_scope(cfg).map_err(|_| HandBack)?;
        let over = (!scope.global).then(|| PathBuf::from(settings::join(&scope.dir, "locales")));
        Ok(Packs { package, over })
    }

    /// The packs of a package directory and an override directory, as given.
    #[cfg(test)]
    pub fn at(package: Option<PathBuf>, over: Option<PathBuf>) -> Packs {
        Packs { package, over }
    }

    /// packLangs: every language with a pack, sorted.
    pub fn langs(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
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
        let file = format!("{lang}.json");
        let base = self.package.as_ref().and_then(|d| read_pack(&d.join(&file)));
        let over = self.over.as_ref().and_then(|d| read_pack(&d.join(&file)));
        let Some(over) = over else { return base };
        let Some(base) = base else { return Some(over) };
        let mut merged = base.0.clone();
        for (k, v) in &over.0 {
            merged.insert(k.clone(), v.clone());
        }
        let mut ask = Map::new();
        for p in [&base, &over] {
            if let Some(Value::Object(a)) = p.0.get("ask") {
                for (k, v) in a {
                    ask.insert(k.clone(), v.clone());
                }
            }
        }
        merged.insert("ask".into(), Value::Object(ask));
        let patterns = over.choice_patterns().or(base.choice_patterns()).cloned().unwrap_or(Value::Array(Vec::new()));
        merged.insert("choice_patterns".into(), patterns);
        Some(Pack(merged))
    }

    /// choicePatterns: every pack's patterns compiled with flags `iu`, a
    /// pattern that does not compile skipped.
    pub fn choice_patterns(&self) -> Result<Vec<(String, Re)>, HandBack> {
        let mut out = Vec::new();
        for l in self.langs() {
            let Some(p) = self.pack(&l) else { continue };
            // `for (const src of …)`: an array's elements, a string's
            // characters; anything else is not iterable (a TypeError).
            let srcs: Vec<String> = match p.choice_patterns() {
                None => continue,
                Some(Value::Array(a)) => a.iter().map(|v| js::to_string(Some(v))).collect(),
                Some(Value::String(s)) => s.chars().map(String::from).collect(),
                Some(_) => return Err(HandBack),
            };
            // `new RegExp(src, "iu")` takes String(src).
            for src in srcs {
                if let Ok(re) = Re::new(&src, "iu") {
                    out.push((l.clone(), re));
                }
            }
        }
        Ok(out)
    }

    /// The pack's `ask.<key>` (or `<key> (WIRE)`), else English's, before
    /// its placeholders are filled. `Err(None)` is the TypeScript's
    /// "language pack <lang>: no ask.<key>" error; a value that is not a
    /// string is `Err(Some(HandBack))`. A `null` entry counts as missing, as
    /// `??` has it.
    pub fn ask_raw(&self, lang: &str, key: &str) -> Result<String, Option<HandBack>> {
        let lookup = |p: Option<Pack>| -> Option<Value> {
            let ask = p?.0.get("ask")?.as_object()?.clone();
            let present = |k: &str| ask.get(k).filter(|v| !v.is_null()).cloned();
            present(key).or_else(|| present(&format!("{key} (WIRE)")))
        };
        match lookup(self.pack(lang)).or_else(|| lookup(self.pack("en"))) {
            None => Err(None),
            Some(Value::String(s)) => Ok(s),
            Some(_) => Err(Some(HandBack)),
        }
    }

    /// askString(lang, key, vars): the pack's `ask.<key>` (or `<key> (WIRE)`),
    /// else English's, with `{name}` placeholders filled. `Err(None)` is the
    /// TypeScript's "language pack <lang>: no ask.<key>" error.
    #[allow(dead_code)]
    pub fn ask_string(&self, lang: &str, key: &str, vars: &[(&str, String)]) -> Result<String, Option<HandBack>> {
        let raw = self.ask_raw(lang, key)?;
        fill(&raw, vars).map_err(Some)
    }

    /// langOfLocale: the pack whose `locale_prefixes` (default: its name) the
    /// locale names, case-insensitively, whole or followed by `_ . - @`.
    #[allow(dead_code)]
    pub fn lang_of_locale(&self, locale: Option<&str>) -> Result<Option<String>, HandBack> {
        let v = locale.unwrap_or("").to_lowercase();
        if v.is_empty() {
            return Ok(None);
        }
        for l in self.langs() {
            let prefixes = match self.pack(&l).and_then(|p| p.0.get("locale_prefixes").cloned()) {
                None | Some(Value::Null) => vec![l.clone()],
                Some(Value::Array(a)) => a.iter().map(|x| x.as_str().map(str::to_string).ok_or(HandBack)).collect::<Result<_, _>>()?,
                Some(_) => return Err(HandBack),
            };
            for p in prefixes {
                let q = p.to_lowercase();
                if v == q || (v.starts_with(&q) && v[q.len()..].starts_with(['_', '.', '-', '@'])) {
                    return Ok(Some(l));
                }
            }
        }
        Ok(None)
    }
}

/// What `k in vars` also finds on a plain object: Object.prototype's own
/// properties. A placeholder naming one is filled with the runtime's own
/// text for it (`String(vars.toString)`), which only the JavaScript has.
const PROTOTYPE_KEYS: [&str; 12] = [
    "constructor", "__defineGetter__", "__defineSetter__", "hasOwnProperty", "__lookupGetter__", "__lookupSetter__",
    "isPrototypeOf", "propertyIsEnumerable", "toString", "valueOf", "__proto__", "toLocaleString",
];

/// askString's `raw.replace(/\{(\w+)\}/g, (m, k) => k in vars ? String(vars[k]) : m)`.
pub fn fill(raw: &str, vars: &[(&str, String)]) -> Result<String, HandBack> {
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
                None if PROTOTYPE_KEYS.contains(&name) => return Err(HandBack),
                None => out.push_str(&rest[open..open + n + 2]),
            }
            rest = &after[n + 1..];
        } else {
            out.push('{');
            rest = after;
        }
    }
    out.push_str(rest);
    Ok(out)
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
        assert_eq!(p.ask_string("en", "zz", &[]), Err(None));
        assert_eq!(p.lang_of_locale(Some("ja_JP.UTF-8")), Ok(Some("ja".into())));
        assert_eq!(p.lang_of_locale(Some("jaa")), Ok(None));
        std::fs::write(over.join("ja.json"), r#"{"lang":"ja","choice_patterns":"xy"}"#).unwrap();
        assert_eq!(p.choice_patterns().unwrap().len(), 3);
        std::fs::write(over.join("ja.json"), r#"{"lang":"ja","choice_patterns":{"a":1}}"#).unwrap();
        assert_eq!(p.choice_patterns().err(), Some(HandBack));
        let _ = std::fs::remove_dir_all(&base);
    }
}
