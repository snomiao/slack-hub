//! `.slack-hub/` scopes and their settings files, as ts/scope.ts reads them:
//! findScope, globalScopeDir, readSettingsFile, readSettings, listAliases,
//! lookupAlias, isRestricted.
//!
//! A file is parsed by rs/src/yaml.rs, bun's own parser: a file bun fails on
//! is the error ts/scope.ts throws with bun's message, as is a file that
//! cannot be read. Nothing here hands back (`Fail::HandBack` is never made
//! here; other modules still match on it until the hand-back is gone).

use crate::config::Config;
use crate::yaml::{self, Js};
use crate::{js, nodepath};
use std::path::Path;

/// Why reading settings stopped.
#[derive(Debug, PartialEq)]
pub enum Fail {
    /// Only the JavaScript can answer.
    HandBack,
    /// The Error ts/scope.ts throws: its message.
    Error(String),
}

pub const SCOPE_DIR: &str = ".slack-hub";
pub const LEGACY_SCOPE_DIR: &str = ".slack-term";

#[derive(Clone, Debug, PartialEq)]
pub struct Scope {
    pub dir: String,
    pub global: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Subscription {
    pub channel: String,
    pub thread_ts: Option<String>,
    pub added: Option<String>,
    pub note: Option<String>,
}

/// ts/scope.ts Settings.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Settings {
    pub prefix: Option<String>,
    pub channel: Option<String>,
    pub as_bot: Option<bool>,
    pub restrict_to_subscriptions: bool,
    pub auto_subscribe: Option<Vec<String>>,
    pub nudge_after_min: Option<f64>,
    pub owner: Option<String>,
    /// In the order the object lists them.
    pub subscriptions: Option<Vec<(String, Subscription)>>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Alias {
    pub name: String,
    pub sub: Subscription,
    pub scope: Scope,
    pub file: &'static str,
}

/// `path.normalize` as the JavaScript has it here: `path.posix.normalize`,
/// or on Windows `path.win32.normalize` (rs/src/nodepath.rs).
pub fn normalize(p: &str) -> String {
    normalize_as(p, nodepath::WIN)
}

fn normalize_as(p: &str, win: bool) -> String {
    if win {
        return nodepath::normalize(p);
    }
    let absolute = p.starts_with('/');
    let trailing = p.ends_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for seg in p.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                if parts.last().is_some_and(|l| *l != "..") {
                    parts.pop();
                } else if !absolute {
                    parts.push("..");
                }
            }
            s => parts.push(s),
        }
    }
    let mut out = parts.join("/");
    if absolute {
        out.insert(0, '/');
    }
    if out.is_empty() {
        return if absolute { "/".into() } else { ".".into() };
    }
    if trailing && !out.ends_with('/') {
        out.push('/');
    }
    out
}

/// `path.join(a, b)`: `\` between the parts on Windows (`path.win32.join`).
pub fn join(a: &str, b: &str) -> String {
    join_as(a, b, nodepath::WIN)
}

fn join_as(a: &str, b: &str, win: bool) -> String {
    if win {
        return nodepath::join(&[a, b]);
    }
    let joined = [a, b].iter().filter(|s| !s.is_empty()).copied().collect::<Vec<_>>().join("/");
    // POSIX here on Windows too: `win` decides, not the platform.
    normalize_as(&joined, false)
}

/// A path as JavaScript has it: a string (what is not UTF-8 replaced).
fn path_str(p: &Path) -> Result<String, Fail> {
    Ok(p.to_string_lossy().into_owned())
}

/// ts/brand.ts preferExisting: `existsSync`, which follows symlinks.
fn prefer_existing(path: String, legacy: String) -> String {
    if !Path::new(&path).exists() && Path::new(&legacy).exists() {
        legacy
    } else {
        path
    }
}

/// ts/scope.ts globalScopeDir: SLACK_HUB_HOME (or SLACK_TERM_HOME), even when
/// empty; else ~/.config/slack-hub, or a legacy ~/.config/slack-term.
pub fn global_scope_dir(cfg: &Config) -> Result<String, Fail> {
    if let Some(h) = cfg.env.get("SLACK_HUB_HOME").or_else(|| cfg.env.get("SLACK_TERM_HOME")) {
        return Ok(h.to_string());
    }
    let base = join(&path_str(cfg.homedir())?, ".config");
    let hub = join(&base, "slack-hub");
    let legacy = join(&base, "slack-term");
    if !Path::new(&join(&hub, "settings.yml")).exists() && Path::new(&join(&legacy, "settings.yml")).exists() {
        return Ok(legacy);
    }
    Ok(prefer_existing(hub, legacy))
}

/// ts/scope.ts findScope: the nearest `.slack-hub/` (or `.slack-term/`) at or
/// above the working directory, else the global one.
pub fn find_scope(cfg: &Config) -> Result<Scope, Fail> {
    find_scope_from(cfg, &normalize(&path_str(&cfg.cwd)?))
}

/// ts/scope.ts findScope(cwd): the same walk from `path.resolve(start)`.
pub fn find_scope_at(cfg: &Config, start: &str) -> Result<Scope, Fail> {
    find_scope_from(cfg, &resolve(cfg, start))
}

/// `path.resolve(p)` from the working directory.
pub fn resolve(cfg: &Config, p: &str) -> String {
    crate::profiles_write::resolve(&cfg.cwd, p)
        .or_else(|| crate::profiles_write::resolve(Path::new(&*cfg.cwd.to_string_lossy()), p))
        .unwrap_or_else(|| normalize(&join(&cfg.cwd.to_string_lossy(), p)))
}

/// `realpathSync(p)`, else `p` when it cannot be resolved (it is not there).
pub fn realpath(p: &str) -> String {
    if let Some(real) = nodepath::realpath_sync(p) {
        return real;
    }
    // A real path bun's Windows realpathSync spells as the system does.
    match std::fs::canonicalize(p) {
        Ok(c) => {
            let c = c.to_string_lossy().into_owned();
            match c.strip_prefix("\\\\?\\UNC\\") {
                Some(rest) => format!("\\\\{rest}"),
                None => c.strip_prefix("\\\\?\\").map_or(c.clone(), str::to_string),
            }
        }
        Err(_) => p.to_string(),
    }
}

fn find_scope_from(cfg: &Config, start: &str) -> Result<Scope, Fail> {
    let mut d = start.to_string();
    loop {
        for name in [SCOPE_DIR, LEGACY_SCOPE_DIR] {
            let c = join(&d, name);
            if Path::new(&c).is_dir() {
                return Ok(Scope { dir: c, global: false });
            }
        }
        // `dirname(d)`, until it gives `d` back (a root, on Windows a drive's
        // or a UNC share's).
        let up = if nodepath::WIN { Some(nodepath::dirname(&d)) } else { Path::new(&d).parent().map(|p| p.to_string_lossy().into_owned()) };
        match up {
            Some(up) if up != d => d = up,
            _ => break,
        }
    }
    Ok(Scope { dir: global_scope_dir(cfg)?, global: true })
}

/// Whether reading `path` failed because it is a directory, which bun reports
/// as `EISDIR: illegal operation on a directory, read`. On Windows the read
/// fails before that, at the open (a directory opens only with
/// FILE_FLAG_BACKUP_SEMANTICS), where bun opens it and its read fails
/// instead: so there it is a directory that opens that way.
pub fn is_dir_read(e: &std::io::Error, path: &str) -> bool {
    #[cfg(unix)]
    {
        let _ = path;
        e.raw_os_error() == Some(libc::EISDIR)
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // ERROR_ACCESS_DENIED; FILE_FLAG_BACKUP_SEMANTICS.
        e.raw_os_error() == Some(5) && std::fs::OpenOptions::new().read(true).custom_flags(0x0200_0000).open(path).and_then(|f| f.metadata()).is_ok_and(|m| m.is_dir())
    }
}

/// `readFileSync(path, "utf8")`: the text (what is not UTF-8 replaced, as
/// the decoder does), `Ok(None)` for ENOENT, or the message bun gives the
/// error.
pub fn read_file(path: &str) -> Result<Option<String>, Fail> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(match String::from_utf8(bytes) {
            Ok(s) => s,
            Err(e) => String::from_utf8_lossy(e.as_bytes()).into_owned(),
        })),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) if is_dir_read(&e, path) => Err(Fail::Error("EISDIR: illegal operation on a directory, read".into())),
        Err(e) => Err(Fail::Error(crate::profiles_write::fs_message(&e, "open", Some(Path::new(path))))),
    }
}

/// `Bun.YAML.parse(text)`; a document bun fails on is its error's message.
pub fn parse(text: &str) -> Result<Js, Fail> {
    yaml::parse(text).map_err(|yaml::YamlError(m)| Fail::Error(m))
}

fn string(v: Option<&Js>) -> Option<&str> {
    v.and_then(Js::as_str)
}

/// `/^\d{10}\.\d{6}$/`.
pub fn is_ts(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 17 && b[10] == b'.' && b.iter().enumerate().all(|(i, c)| i == 10 || c.is_ascii_digit())
}

/// ts/scope.ts validAliasName.
pub fn valid_alias_name(name: &str) -> bool {
    let b = name.as_bytes();
    let ok = |c: &u8| c.is_ascii_lowercase() || c.is_ascii_digit();
    !b.is_empty() && b.len() <= 64 && ok(&b[0]) && b[1..].iter().all(|c| ok(c) || matches!(c, b'.' | b'_' | b'-')) && !is_ts(name)
}

fn as_subscription(v: &Js) -> Option<Subscription> {
    if !v.is_object() {
        return None;
    }
    let channel = string(v.get("channel")).filter(|c| !c.is_empty())?;
    Some(Subscription {
        channel: channel.to_string(),
        thread_ts: string(v.get("thread_ts")).filter(|t| is_ts(t)).map(str::to_string),
        added: string(v.get("added")).map(str::to_string),
        note: string(v.get("note")).map(str::to_string),
    })
}

/// The keys an object made from `{}` answers to without owning them.
const PROTO_KEYS: &[&str] = &[
    "__proto__", "constructor", "hasOwnProperty", "isPrototypeOf", "propertyIsEnumerable", "toLocaleString",
    "toString", "valueOf", "__defineGetter__", "__defineSetter__", "__lookupGetter__", "__lookupSetter__",
];

/// `o[k] = v` on an object literal (`__proto__`, which would set its
/// prototype, is no valid alias name and never comes here).
fn assign<T>(items: &mut Vec<(String, T)>, k: &str, v: T) -> Result<(), Fail> {
    match items.iter_mut().find(|(n, _)| n == k) {
        Some(slot) => slot.1 = v,
        None => items.push((k.to_string(), v)),
    }
    Ok(())
}

/// readSettingsFile's validation of a parsed document.
pub fn settings_of(raw: &Js) -> Result<Settings, Fail> {
    let mut s = Settings::default();
    let Js::Obj(_) = raw else { return Ok(s) };
    match raw.get("prefix") {
        Some(Js::Str(p)) if !js::trim(p).is_empty() => s.prefix = Some(js::trim(p).to_string()),
        Some(Js::Arr(a)) if a.len() == 1 => {
            if let Js::Str(lane) = &a[0] {
                s.prefix = Some(format!("[{lane}]"));
            }
        }
        _ => {}
    }
    s.channel = string(raw.get("channel")).filter(|c| !c.is_empty()).map(str::to_string);
    if let Some(Js::Bool(b)) = raw.get("as_bot") {
        s.as_bot = Some(*b);
    }
    s.restrict_to_subscriptions = raw.get("restrict_to_subscriptions") == Some(&Js::Bool(true));
    if let Some(Js::Arr(a)) = raw.get("auto_subscribe") {
        s.auto_subscribe = Some(a.iter().filter_map(Js::as_str).map(str::to_string).collect());
    }
    if let Some(Js::Num(n)) = raw.get("nudge_after_min") {
        if *n > 0.0 {
            s.nudge_after_min = Some(*n);
        }
    }
    s.owner = string(raw.get("owner")).filter(|o| !o.is_empty()).map(str::to_string);
    if let Some(subs) = raw.get("subscriptions").filter(|v| v.is_object()) {
        let mut out = Vec::new();
        for (k, v) in subs.entries() {
            if let Some(sub) = as_subscription(v) {
                if valid_alias_name(&k) {
                    assign(&mut out, &k, sub)?;
                }
            }
        }
        s.subscriptions = Some(yaml::js_order(&out).into_iter().cloned().collect());
    }
    Ok(s)
}

/// ts/scope.ts readSettingsFile: one settings file, validated; a missing file
/// is no settings, an unreadable one the error the JavaScript throws.
pub fn read_settings_file(path: &str) -> Result<Settings, Fail> {
    let text = match read_file(path) {
        Ok(Some(t)) => t,
        Ok(None) => return Ok(Settings::default()),
        Err(Fail::Error(m)) => return Err(Fail::Error(format!("{path}: {m}"))),
        Err(f) => return Err(f),
    };
    settings_of(&parse(&text).map_err(|f| match f {
        Fail::Error(m) => Fail::Error(format!("{path}: {m}")),
        f => f,
    })?)
}

/// ts/scope.ts readSettings: settings.yml with settings.local.yml over it.
pub fn read_settings(scope: &Scope) -> Result<Settings, Fail> {
    let base = read_settings_file(&join(&scope.dir, "settings.yml"))?;
    let mut local = read_settings_file(&join(&scope.dir, "settings.local.yml"))?;
    local.restrict_to_subscriptions = false;
    local.auto_subscribe = None;
    local.owner = None;
    if base.restrict_to_subscriptions {
        local.subscriptions = None;
        local.prefix = None;
        local.as_bot = None;
        local.channel = None;
    }
    let mut subs = base.subscriptions.clone().unwrap_or_default();
    for (k, v) in local.subscriptions.clone().unwrap_or_default() {
        assign(&mut subs, &k, v)?;
    }
    Ok(Settings {
        prefix: local.prefix.or(base.prefix),
        channel: local.channel.or(base.channel),
        as_bot: local.as_bot.or(base.as_bot),
        restrict_to_subscriptions: base.restrict_to_subscriptions,
        auto_subscribe: base.auto_subscribe,
        nudge_after_min: local.nudge_after_min.or(base.nudge_after_min),
        owner: base.owner,
        subscriptions: (!subs.is_empty()).then(|| yaml::js_order(&subs).into_iter().cloned().collect()),
    })
}

/// ts/scope.ts isRestricted.
pub fn is_restricted(scope: &Scope) -> Result<bool, Fail> {
    Ok(read_settings_file(&join(&scope.dir, "settings.yml"))?.restrict_to_subscriptions)
}

/// `a.localeCompare(b)` for alias names (`[a-z0-9._-]`): punctuation, then
/// digits, then letters, as ICU's root collation orders them.
fn alias_order(a: &str, b: &str) -> std::cmp::Ordering {
    let rank = |c: u8| match c {
        b'_' => 0,
        b'-' => 1,
        b'.' => 2,
        b'0'..=b'9' => 3 + (c - b'0') as u32,
        _ => 13 + c as u32,
    };
    a.bytes().map(rank).cmp(b.bytes().map(rank))
}

/// ts/scope.ts listAliases: settings.yml's subscriptions not overridden in
/// settings.local.yml, then settings.local.yml's (none when restricted).
pub fn list_aliases(scope: &Scope) -> Result<Vec<Alias>, Fail> {
    let base_file = read_settings_file(&join(&scope.dir, "settings.yml"))?;
    let base = base_file.subscriptions.unwrap_or_default();
    let local = if base_file.restrict_to_subscriptions {
        Vec::new()
    } else {
        read_settings_file(&join(&scope.dir, "settings.local.yml"))?.subscriptions.unwrap_or_default()
    };
    let mut out = Vec::new();
    for (name, sub) in &base {
        // `!local[name]`: what every object inherits counts as there.
        if !local.iter().any(|(n, _)| n == name) && !PROTO_KEYS.contains(&name.as_str()) {
            out.push(Alias { name: name.clone(), sub: sub.clone(), scope: scope.clone(), file: "settings.yml" });
        }
    }
    for (name, sub) in local {
        out.push(Alias { name, sub, scope: scope.clone(), file: "settings.local.yml" });
    }
    out.sort_by(|a, b| alias_order(&a.name, &b.name));
    Ok(out)
}

/// ts/scope.ts lookupAlias: in the nearest scope, then the global one.
#[allow(dead_code)] // for the handlers of read, reply, alias, … once ported
pub fn lookup_alias(cfg: &Config, name: &str) -> Result<Option<Alias>, Fail> {
    if !valid_alias_name(name) {
        return Ok(None);
    }
    let near = find_scope(cfg)?;
    let scopes = if near.global { vec![near] } else { vec![near, Scope { dir: global_scope_dir(cfg)?, global: true }] };
    for s in &scopes {
        if let Some(a) = list_aliases(s)?.into_iter().find(|a| a.name == name) {
            return Ok(Some(a));
        }
    }
    Ok(None)
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::yaml::tests::{corpus, enc};
    use serde_json::{json, Value};

    pub fn enc_settings(s: &Settings) -> Value {
        let mut o: Vec<Value> = Vec::new();
        let num = |n: f64| enc(&Js::Num(n));
        if let Some(p) = &s.prefix {
            o.push(json!(["prefix", p]));
        }
        if let Some(c) = &s.channel {
            o.push(json!(["channel", c]));
        }
        if let Some(b) = s.as_bot {
            o.push(json!(["as_bot", b]));
        }
        if s.restrict_to_subscriptions {
            o.push(json!(["restrict_to_subscriptions", true]));
        }
        if let Some(a) = &s.auto_subscribe {
            o.push(json!(["auto_subscribe", a]));
        }
        if let Some(n) = s.nudge_after_min {
            o.push(json!(["nudge_after_min", num(n)]));
        }
        if let Some(w) = &s.owner {
            o.push(json!(["owner", w]));
        }
        if let Some(subs) = &s.subscriptions {
            let entries: Vec<Value> = subs
                .iter()
                .map(|(k, v)| {
                    let mut f = vec![json!(["channel", v.channel])];
                    for (name, val) in [("thread_ts", &v.thread_ts), ("added", &v.added), ("note", &v.note)] {
                        if let Some(x) = val {
                            f.push(json!([name, x]));
                        }
                    }
                    json!([k, { "$o": f }])
                })
                .collect();
            o.push(json!(["subscriptions", { "$o": entries }]));
        }
        json!({ "$o": o })
    }

    /// readSettingsFile over each document of the corpus, against bun's.
    #[test]
    fn settings_agree_with_bun() {
        let mut failures = Vec::new();
        for c in corpus() {
            let yaml = c["yaml"].as_str().unwrap();
            let got = match yaml::parse(yaml) {
                Ok(raw) => match settings_of(&raw) {
                    Ok(s) => enc_settings(&s),
                    Err(f) => json!({ "$fail": format!("{f:?}") }),
                },
                // readSettingsFile's message: `<file>: ` and bun's.
                Err(yaml::YamlError(m)) => json!({ "$error": format!("<file>: {m}") }),
            };
            let expected = match c["rust"].as_str() {
                Some(own) => json!({ "$error": format!("<file>: {own}") }),
                None => c["settings"].clone(),
            };
            if got != expected {
                failures.push(format!("{yaml:?}: {got} != bun's {expected}"));
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    fn scope_with(base: &str, local: &str) -> Scope {
        let dir = std::env::temp_dir().join(format!("slack-settings-test-{}-{}", std::process::id(), base.len()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("settings.yml"), base).unwrap();
        std::fs::write(dir.join("settings.local.yml"), local).unwrap();
        Scope { dir: dir.to_str().unwrap().to_string(), global: false }
    }

    fn names(aliases: &[Alias]) -> Vec<(&str, &str, Option<&str>, &str)> {
        aliases.iter().map(|a| (a.name.as_str(), a.sub.channel.as_str(), a.sub.thread_ts.as_deref(), a.file)).collect()
    }

    /// readSettings and listAliases over the same files, against what bun printed.
    #[test]
    fn merged_as_bun_merges_them() {
        let scope = scope_with(
            "prefix: \"[base]\"\nchannel: C00000001\nnudge_after_min: 5\nowner: ~/o\nauto_subscribe: [D00000001]\nsubscriptions:\n  b-1: {channel: C00000001}\n  shared: {channel: C00000002}\n  constructor: {channel: C00000003}\n  \"10\": {channel: C00000004}\n",
            "prefix: [local]\nas_bot: true\nowner: ~/x\nrestrict_to_subscriptions: true\nnudge_after_min: 9\nsubscriptions:\n  shared: {channel: C00000009, thread_ts: \"1700000000.000100\"}\n  a_1: {channel: C00000005}\n  \"2\": {channel: C00000006}\n",
        );
        let s = read_settings(&scope).unwrap();
        assert_eq!((s.prefix.as_deref(), s.channel.as_deref(), s.as_bot, s.nudge_after_min, s.owner.as_deref(), s.restrict_to_subscriptions), (Some("[local]"), Some("C00000001"), Some(true), Some(9.0), Some("~/o"), false));
        assert_eq!(s.auto_subscribe, Some(vec!["D00000001".to_string()]));
        let subs: Vec<&str> = s.subscriptions.as_ref().unwrap().iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(subs, ["2", "10", "b-1", "shared", "constructor", "a_1"]);
        assert_eq!(
            names(&list_aliases(&scope).unwrap()),
            [("10", "C00000004", None, "settings.yml"), ("2", "C00000006", None, "settings.local.yml"), ("a_1", "C00000005", None, "settings.local.yml"), ("b-1", "C00000001", None, "settings.yml"), ("shared", "C00000009", Some("1700000000.000100"), "settings.local.yml")]
        );
        std::fs::remove_dir_all(&scope.dir).unwrap();

        let scope = scope_with("restrict_to_subscriptions: true\nprefix: x\nsubscriptions:\n  b: {channel: C00000001}\n", "prefix: y\nchannel: C00000009\nas_bot: false\nsubscriptions:\n  a: {channel: C00000002}\n");
        let s = read_settings(&scope).unwrap();
        assert_eq!((s.prefix.as_deref(), s.channel.as_deref(), s.as_bot, s.restrict_to_subscriptions), (Some("x"), None, None, true));
        assert_eq!(names(&list_aliases(&scope).unwrap()), [("b", "C00000001", None, "settings.yml")]);
        assert!(is_restricted(&scope).unwrap());
        std::fs::remove_dir_all(&scope.dir).unwrap();
    }

    #[test]
    fn paths() {
        for win in [false, true] {
            assert_eq!(join_as("a", "b", win) == join("a", "b"), win == nodepath::WIN);
        }
        assert_eq!(join_as("C:\\Users\\alice\\.config", "slack-hub", true), "C:\\Users\\alice\\.config\\slack-hub");
        assert_eq!(join_as("C:/w/./x/..", "settings.yml", true), "C:\\w\\settings.yml");
        assert_eq!(join_as("\\\\srv\\shr", ".slack-hub", true), "\\\\srv\\shr\\.slack-hub");
        assert_eq!(normalize_as("C:\\w\\d", true), "C:\\w\\d");
        assert_eq!(normalize_as("/w/d/", false), "/w/d/");
        let join = |a: &str, b: &str| join_as(a, b, false);
        assert_eq!(join("/a/b/", "settings.yml"), "/a/b/settings.yml");
        assert_eq!(join("", "settings.yml"), "settings.yml");
        assert_eq!(join("./x/../y", "settings.yml"), "y/settings.yml");
        assert_eq!(join("/a//b/../../..", "s"), "/s");
        assert_eq!(join("../a", "s"), "../a/s");
    }

    #[test]
    fn alias_names_sort_as_locale_compare() {
        let mut names = ["a.b", "a-b", "a_b", "a0", "ab", "a", "b", "0", "9", "a9", "a-", "a.", "a_", "z", "1a", "a--b", "a-.b", "a._b", "aa", "a.a", "a-a", "a_a"];
        names.sort_by(|a, b| alias_order(a, b));
        // bun: [...names].sort((a, b) => a.localeCompare(b))
        assert_eq!(names, ["0", "1a", "9", "a", "a_", "a_a", "a_b", "a-", "a--b", "a-.b", "a-a", "a-b", "a.", "a._b", "a.a", "a.b", "a0", "a9", "aa", "ab", "b", "z"]);
    }
}
