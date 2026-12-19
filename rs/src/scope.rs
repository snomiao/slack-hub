//! What ts/scope.ts writes, and the registry it keeps: atomicWrite,
//! withFileLock, registerScope and registeredScopes (`~/.config/slack-hub/
//! scopes`), initScope, updateSettings (settings.yml keeps its leading
//! comments), setAlias, unsetAlias, sharedWriteRefusal and whoSubscribes.
//! settings.rs reads the same files; yaml.rs writes their YAML.
//!
//! Every failure is reported here, in the words bun's `fs` uses
//! (`ENOENT: no such file or directory, rename 'a' -> 'b'`). Nothing here
//! hands back: `Fail::HandBack` only carries one up from a helper of another
//! module (the HTTP client's, say) to `serve`.

use crate::config::Config;
use crate::settings::{self, Alias, Scope, Subscription};
use crate::yaml::{self, Js, Obj};
use crate::{js, nodepath, out, profiles_write};
use std::path::Path;

/// Why a scope operation stopped.
#[derive(Debug, PartialEq)]
pub enum Fail {
    /// A helper of another module handed the invocation back.
    HandBack,
    /// A thrown Error: its message.
    Error(String),
    /// ts/scope.ts RestrictedError: its message.
    Restricted(String),
}

impl From<settings::Fail> for Fail {
    fn from(f: settings::Fail) -> Fail {
        match f {
            settings::Fail::HandBack => Fail::HandBack,
            settings::Fail::Error(m) => Fail::Error(m),
        }
    }
}

pub const SUBDIRS: [&str; 4] = ["inbox", "archived", "outbox", "sent"];

pub const LOCAL_HEADER: &str = "# Written by `slack alias set/unset`; wins over settings.yml. Safe to edit by hand.\n";

/// ts/scope.ts README.
pub const README: &str = r#"# .slack-hub/

State for [slack-hub](https://github.com/snomiao/slack-hub) in this directory.
`slack` uses the nearest `.slack-hub/` walking up from where it runs (like
`.git`), so everything below this directory shares it. Without one it uses
~/.config/slack-hub/.

Nothing here is committed: `.gitignore` holds `*`.

| Path | What |
|---|---|
| `settings.yml` | yours to edit: `prefix` (put in front of every `slack reply`, e.g. `"[design]"`), `channel` (default), `as_bot`, `subscriptions` |
| `settings.local.yml` | written by `slack alias set/unset`; same keys, wins over `settings.yml` |
| `inbox/` → `archived/` | one file per incoming message (`slack stream --inbox`): who, where, the text with secrets redacted, a files count, the permalink. Handled = moved to `archived/`, by `slack done` or by a sent outbox reply with `in_reply_to` |
| `outbox/` → `sent/` | one file per queued reply (`slack outbox add`, redacted); `slack outbox flush` sends them and moves each to `sent/` with its ts and permalink. A failure stays, with `error` and `attempts` |

`restrict_to_subscriptions`, `auto_subscribe` and `nudge_after_min` count only in
`settings.yml`. With `restrict_to_subscriptions: true`, only `settings.yml`'s
subscriptions count, `slack alias set` refuses (the owner uses `--shared`), and
`reply` / `outbox flush` refuse any other thread.

`subscriptions` maps an alias to a place:

    subscriptions:
      board:
        channel: C00000001
        thread_ts: "1700000000.000100"

## Commands

    slack alias ls                         # the aliases here
    slack alias set <name> <permalink>     # name a thread (a reply's permalink names its root)
    slack alias unset <name>
    slack read <name>                      # read the thread
    slack reply <name> '<text>'            # reply in it, with the prefix, behind the --code gate
    slack reply --to <permalink> '<text>'  # reply in the thread where that message is
    slack reply <name> --to <permalink> …  # refused when that message is in another thread
    slack inbox ls | listen | nudge        # what was routed here
    slack done <file|ts>                   # handled without a reply
    slack outbox add <name> '<text>' --in-reply-to <ts>
    slack outbox flush                     # send the queue (one --code for the batch)
    slack alias who <channel> <ts>         # which dirs subscribe a thread
"#;

/// ts/scope.ts SETTINGS: the commented template of a new settings.yml.
pub const SETTINGS: &str = r#"# slack-hub settings for this directory. settings.local.yml (written by
# `slack alias`) has the same keys and wins over this file.
#
# prefix: "[lane]"      # put in front of every `slack reply`; never doubled
# channel: C00000001    # default channel
# as_bot: false         # reply as the bot (SLACK_BOT_TOKEN)
# subscriptions:        # alias -> place (`slack alias set` writes settings.local.yml)
#   board:
#     channel: C00000001
#     thread_ts: "1700000000.000100"
#
# Only here, never in settings.local.yml:
# restrict_to_subscriptions: true  # the subscriptions above are the whole allowlist,
#                                  # and prefix / as_bot / channel come from here only
# owner: ~/ws/x/tree/shr           # with restrict: --shared writes run only from under it
# auto_subscribe: [D00000001]      # new top-level messages there are subscribed here
# nudge_after_min: 30              # `slack inbox nudge` reports what waits longer
"#;

// ─────────────────────────────── the file system ───────────────────────────────

/// `Date.now()`.
pub fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

/// `new Date().toISOString()`.
pub fn now_iso() -> String {
    chrono::Utc::now().format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()
}

/// `statSync(path).mtimeMs`.
pub fn mtime_ms(meta: &std::fs::Metadata) -> Option<f64> {
    let d = meta.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?;
    Some(d.as_secs() as f64 * 1000.0 + f64::from(d.subsec_nanos()) / 1e6)
}

/// The error bun's `fs` throws for `syscall` on `path`.
pub fn fs_error(e: &std::io::Error, syscall: &str, path: &str) -> Fail {
    Fail::Error(profiles_write::fs_message(e, syscall, Some(Path::new(path))))
}

/// renameSync's error: `CODE: text, rename 'from' -> 'to'`.
pub fn rename_error(e: &std::io::Error, from: &str, to: &str) -> Fail {
    Fail::Error(format!("{} '{from}' -> '{to}'", profiles_write::fs_message(e, "rename", None)))
}

/// `path.dirname(p)`: Node's posix algorithm, or on Windows its win32 one
/// (rs/src/nodepath.rs).
pub fn dirname(p: &str) -> String {
    dirname_as(p, nodepath::WIN)
}

fn dirname_as(p: &str, win: bool) -> String {
    if win {
        return nodepath::dirname(p);
    }
    let b = p.as_bytes();
    if b.is_empty() {
        return ".".into();
    }
    let root = b[0] == b'/';
    let mut end = None;
    let mut matched_slash = true;
    for i in (1..b.len()).rev() {
        if b[i] == b'/' {
            if !matched_slash {
                end = Some(i);
                break;
            }
        } else {
            matched_slash = false;
        }
    }
    match end {
        None if root => "/".into(),
        None => ".".into(),
        Some(1) if root => "//".into(),
        Some(e) => p[..e].to_string(),
    }
}

/// `mkdirSync(dir, { recursive: true })`. On Windows, where bun 1.4.0 throws
/// for some paths it should make (rs/src/profiles_write.rs), its error;
/// where what it does is not known, the directory is made.
pub fn mkdir_p(dir: &str) -> Result<(), Fail> {
    if let Err(Some(message)) = profiles_write::bun_mkdir_on_windows(dir) {
        return Err(Fail::Error(message));
    }
    if Path::new(dir).is_dir() {
        return Ok(());
    }
    std::fs::create_dir_all(dir).map_err(|e| fs_error(&e, "mkdir", dir))
}

/// ts/scope.ts atomicWrite: `<path>.tmp-<pid>-<Date.now()>`, mode 0600, then
/// a rename over `path`, so a reader never sees half a file.
pub fn atomic_write(path: &str, body: &str) -> Result<(), Fail> {
    use std::io::Write;
    mkdir_p(&dirname(path))?;
    let tmp = format!("{path}.tmp-{}-{}", std::process::id(), now_ms());
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.open(&tmp).map_err(|e| fs_error(&e, "open", &tmp))?;
    file.write_all(body.as_bytes()).map_err(|e| Fail::Error(profiles_write::fs_message(&e, "write", None)))?;
    drop(file);
    std::fs::rename(&tmp, path).map_err(|e| rename_error(&e, &tmp, path))
}

/// The lock of ts/scope.ts withFileLock: taken over once older than this.
const STALE_MS: f64 = 10_000.0;
/// How long a held lock is waited for.
const WAIT_MS: u64 = 5_000;

/// ts/scope.ts withFileLock: hold `<path>.lock` (created O_EXCL) around `f`.
/// A lock older than 10 s is a crashed writer's and is taken over; one held
/// longer than 5 s is an error. Napping 25 ms between tries. A stale lock
/// that cannot be taken away (a directory) is waited for like a held one,
/// where the JavaScript would try to take it away forever.
pub fn with_file_lock<T>(path: &str, f: impl FnOnce() -> Result<T, Fail>) -> Result<T, Fail> {
    let lock = format!("{path}.lock");
    mkdir_p(&dirname(&lock))?;
    let until = now_ms() + WAIT_MS;
    loop {
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&lock) {
            Ok(_) => break,
            Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => return Err(fs_error(&e, "open", &lock)),
            Err(_) => {}
        }
        match std::fs::metadata(&lock).ok().and_then(|m| mtime_ms(&m)) {
            Some(m) if now_ms() as f64 - m > STALE_MS && std::fs::remove_file(&lock).is_ok() => continue,
            Some(_) => {}
            None => continue,
        }
        if now_ms() > until {
            return Err(Fail::Error(format!("{lock} is held by another writer")));
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    let r = f();
    let _ = std::fs::remove_file(&lock);
    r
}

/// `existsSync(path)`: follows symlinks.
fn exists(path: &str) -> bool {
    Path::new(path).exists()
}

/// ts/brand.ts scopeDirIn: `<parent>/.slack-hub`, or a legacy `.slack-term`
/// when only that one is there.
pub fn scope_dir_in(parent: &str) -> String {
    let new = settings::join(parent, settings::SCOPE_DIR);
    let legacy = settings::join(parent, settings::LEGACY_SCOPE_DIR);
    if !exists(&new) && exists(&legacy) {
        legacy
    } else {
        new
    }
}

// ─────────────────────────────── the registry ───────────────────────────────

/// `<global scope>/scopes`: every `.slack-hub/` on this machine, one per line.
pub fn registry_path(cfg: &Config) -> Result<String, Fail> {
    Ok(settings::join(&settings::global_scope_dir(cfg)?, "scopes"))
}

/// ts/scope.ts registeredDirs: the registry's lines, trimmed, without blanks
/// and `#` comments; none when it cannot be read.
fn registered_dirs(path: &str) -> Vec<String> {
    let Ok(bytes) = std::fs::read(path) else { return Vec::new() };
    String::from_utf8_lossy(&bytes).split('\n').map(js::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).map(str::to_string).collect()
}

/// ts/scope.ts registerScope: remember `dir` (a `.slack-hub/` path).
pub fn register_scope(cfg: &Config, dir: &str) -> Result<(), Fail> {
    let p = registry_path(cfg)?;
    with_file_lock(&p, || {
        let mut have = registered_dirs(&p);
        if have.iter().any(|d| d == dir) {
            return Ok(());
        }
        have.push(dir.to_string());
        atomic_write(&p, &format!("{}\n", have.join("\n")))
    })
}

/// ts/scope.ts registeredScopes: the registered dirs that are directories,
/// then the global scope when it has settings of its own.
pub fn registered_scopes(cfg: &Config) -> Result<Vec<Scope>, Fail> {
    let mut out: Vec<Scope> = registered_dirs(&registry_path(cfg)?)
        .into_iter()
        .filter(|d| Path::new(d).is_dir())
        .map(|dir| Scope { dir, global: false })
        .collect();
    let g = settings::global_scope_dir(cfg)?;
    let has_settings = exists(&settings::join(&g, "settings.yml")) || exists(&settings::join(&g, "settings.local.yml"));
    if has_settings && !out.iter().any(|s| s.dir == g) {
        out.push(Scope { dir: g, global: true });
    }
    Ok(out)
}

/// ts/scope.ts whoSubscribes: the aliases of `scopes` that take a message in
/// `channel`, thread `thread_or_ts` (channel-only ones take all of it).
pub fn who_subscribes(scopes: &[Scope], channel: &str, thread_or_ts: &str) -> Result<Vec<Alias>, Fail> {
    let mut out = Vec::new();
    for s in scopes {
        for a in settings::list_aliases(s)? {
            if a.sub.channel == channel && a.sub.thread_ts.as_deref().is_none_or(|t| t == thread_or_ts) {
                out.push(a);
            }
        }
    }
    Ok(out)
}

// ─────────────────────────────── initScope ───────────────────────────────

/// What `init_apply` will do, worked out without changing anything.
pub struct InitPlan {
    pub dir: String,
    settings: String,
    register: bool,
}

/// The first half of ts/scope.ts initScope: where the scope goes and what its
/// settings.yml says (`given`: prefix, channel, as_bot).
pub fn init_check(cfg: &Config, parent: &str, given: &Obj) -> Result<InitPlan, Fail> {
    let dir = scope_dir_in(&settings::resolve(cfg, parent));
    let settings = if given.is_empty() { SETTINGS.to_string() } else { format!("{SETTINGS}\n{}\n", yaml::stringify(&Js::Obj(given.clone()))) };
    let register = dir != settings::global_scope_dir(cfg)?;
    Ok(InitPlan { dir, settings, register })
}

/// The rest of ts/scope.ts initScope: make (or complete) the scope; what it
/// made, in order. Idempotent: what is there is kept.
pub fn init_apply(cfg: &Config, plan: &InitPlan) -> Result<Vec<String>, Fail> {
    let dir = &plan.dir;
    let mut created = Vec::new();
    mkdir_p(dir)?;
    for sub in SUBDIRS {
        let d = settings::join(dir, sub);
        if !exists(&d) {
            mkdir_p(&d)?;
            created.push(format!("{sub}/"));
        }
    }
    for (name, body) in [(".gitignore", "*\n"), ("README.md", README), ("settings.yml", plan.settings.as_str())] {
        let p = settings::join(dir, name);
        if !exists(&p) {
            atomic_write(&p, body)?;
            created.push(name.to_string());
        }
    }
    if plan.register {
        register_scope(cfg, dir)?;
    }
    Ok(created)
}

// ─────────────────────────────── settings files ───────────────────────────────

/// ts/scope.ts leadingComments: the comment block a settings file starts with
/// (blank lines inside it included), ending in one newline.
fn leading_comments(text: &str) -> String {
    let mut head: Vec<&str> = Vec::new();
    for l in text.split('\n') {
        if l.starts_with('#') || (js::trim(l).is_empty() && !head.is_empty()) {
            head.push(l);
        } else {
            break;
        }
    }
    if head.is_empty() {
        return String::new();
    }
    format!("{}\n", head.join("\n").trim_end_matches('\n'))
}

/// A settings file as updateSettings reads it: its text (none when missing)
/// and the object it holds (`{}` for anything else).
fn read_settings_object(path: &str) -> Result<(Option<String>, Obj), Fail> {
    let prefixed = |m: String| Fail::Error(format!("{path}: {m}"));
    let text = match settings::read_file(path) {
        Ok(t) => t,
        Err(settings::Fail::Error(m)) => return Err(prefixed(m)),
        Err(f) => return Err(f.into()),
    };
    let raw = match text.as_deref().map(settings::parse).transpose() {
        Ok(Some(Js::Obj(o))) => o,
        Ok(_) => Obj::default(),
        Err(settings::Fail::Error(m)) => return Err(prefixed(m)),
        Err(f) => return Err(f.into()),
    };
    Ok((text, raw))
}

/// `name` as an index of a JavaScript array, when it is one.
fn array_index(name: &str) -> Option<usize> {
    js::is_index_key(name).then(|| name.parse().ok()).flatten()
}

/// ts/scope.ts updateSettings: read-modify-write settings.local.yml (or with
/// `shared` settings.yml, keeping its leading comments) under its lock.
pub fn update_settings(scope: &Scope, shared: bool, f: impl FnOnce(&mut Obj) -> Result<(), Fail>) -> Result<(), Fail> {
    let path = settings::join(&scope.dir, if shared { "settings.yml" } else { "settings.local.yml" });
    with_file_lock(&path, || {
        let (text, mut raw) = read_settings_object(&path)?;
        let header = if shared { leading_comments(text.as_deref().unwrap_or("")) } else { LOCAL_HEADER.to_string() };
        f(&mut raw)?;
        atomic_write(&path, &format!("{header}{}\n", yaml::stringify(&Js::Obj(raw))))
    })
}

/// ts/scope.ts RestrictedError's own message.
fn restricted(scope: &Scope) -> Fail {
    Fail::Restricted(format!(
        "{} is restricted (restrict_to_subscriptions in settings.yml): only its owner adds subscriptions, with `slack alias set --shared` run from the owner's directory",
        scope.dir
    ))
}

/// ts/scope.ts sharedWriteRefusal: why the process in `cwd` may not write
/// the scope's settings.yml, or `None` when it may.
pub fn shared_write_refusal(cfg: &Config, scope: &Scope, cwd: &str) -> Result<Option<String>, Fail> {
    if !settings::is_restricted(scope)? {
        return Ok(None);
    }
    let Some(owner) = settings::read_settings_file(&settings::join(&scope.dir, "settings.yml"))?.owner else {
        return Ok(Some(format!("{} is restricted and names no `owner` in settings.yml: nobody may write it with --shared (edit the file)", scope.dir)));
    };
    let home = cfg.homedir().to_string_lossy().into_owned();
    let expanded = match owner.strip_prefix('~') {
        // The home directory is a replacement string there.
        Some(rest) if rest.is_empty() || rest.starts_with('/') => format!("{}{rest}", js_replacement(&home, "~", rest)),
        _ => owner.clone(),
    };
    // `realpathSync(resolve(p))`, else `resolve(p)`.
    let real = |p: &str| settings::realpath(&settings::resolve(cfg, p));
    let o = real(&expanded);
    let c = real(cwd);
    let under = if o.ends_with('/') { o.clone() } else { format!("{o}/") };
    if c == o || c.starts_with(&under) {
        return Ok(None);
    }
    Ok(Some(format!("{} is owned by {owner}: --shared writes run only from under that directory", scope.dir)))
}

/// What `String.prototype.replace` puts in place of `matched` (no capture
/// groups, the match at the start, `after` behind it) for `replacement`:
/// GetSubstitution's `$$`, `$&`, `` $` `` and `$'`; anything else as written.
fn js_replacement(replacement: &str, matched: &str, after: &str) -> String {
    let mut out = String::new();
    let mut chars = replacement.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '$' {
            out.push(c);
            continue;
        }
        match chars.peek() {
            Some('$') => out.push('$'),
            Some('&') => out.push_str(matched),
            Some('`') => {}
            Some('\'') => out.push_str(after),
            _ => {
                out.push('$');
                continue;
            }
        }
        chars.next();
    }
    out
}

/// ts/scope.ts setAlias: add or replace an alias in settings.local.yml (or
/// with `shared`, settings.yml), stamped `added` now unless `sub` says when;
/// the alias it replaced. A restricted scope refuses the local write, and a
/// shared one from outside its owner dir (unless `as_owner`).
pub fn set_alias(cfg: &Config, scope: &Scope, name: &str, sub: &Subscription, shared: bool, as_owner: bool) -> Result<Option<Subscription>, Fail> {
    if !settings::valid_alias_name(name) {
        return Err(Fail::Error(format!("invalid alias name \"{name}\" (a-z 0-9 . _ -, at most 64, not a bare ts)")));
    }
    if !shared && settings::is_restricted(scope)? {
        return Err(restricted(scope));
    }
    if shared && !as_owner {
        let cwd = cfg.cwd.to_string_lossy();
        if let Some(why) = shared_write_refusal(cfg, scope, &cwd)? {
            return Err(Fail::Restricted(why));
        }
    }
    let before = settings::list_aliases(scope)?.into_iter().find(|a| a.name == name).map(|a| a.sub);
    update_settings(scope, shared, |raw| {
        let mut entry = Obj::default();
        entry.set("channel".into(), Js::Str(sub.channel.clone()));
        if let Some(t) = sub.thread_ts.as_ref().filter(|t| !t.is_empty()) {
            entry.set("thread_ts".into(), Js::Str(t.clone()));
        }
        entry.set("added".into(), Js::Str(sub.added.clone().unwrap_or_else(now_iso)));
        if let Some(n) = sub.note.as_ref().filter(|n| !n.is_empty()) {
            entry.set("note".into(), Js::Str(n.clone()));
        }
        match raw.get_mut("subscriptions") {
            Some(Js::Obj(subs)) => subs.set(name.to_string(), Js::Obj(entry)),
            // `subs[name] = …` on a list: an index sets an element (one past
            // the end leaves holes, which YAML.stringify skips); another name
            // is a property YAML.stringify does not write.
            Some(Js::Arr(list)) => match array_index(name) {
                Some(i) if i < list.len() => list[i] = Js::Obj(entry),
                Some(_) => list.push(Js::Obj(entry)),
                None => {}
            },
            _ => {
                let mut subs = Obj::default();
                subs.set(name.to_string(), Js::Obj(entry));
                raw.set("subscriptions".into(), Js::Obj(subs));
            }
        }
        Ok(())
    })?;
    Ok(before)
}

/// What ts/scope.ts unsetAlias found.
#[derive(Debug, PartialEq)]
pub enum Unset {
    Removed,
    Absent,
    /// Defined in settings.yml, and not `shared`.
    InSettingsYml,
}

/// ts/scope.ts unsetAlias: remove an alias from settings.local.yml, or with
/// `shared` from settings.yml (whose owner rule applies).
pub fn unset_alias(cfg: &Config, scope: &Scope, name: &str, shared: bool) -> Result<Unset, Fail> {
    let Some(a) = settings::list_aliases(scope)?.into_iter().find(|a| a.name == name) else { return Ok(Unset::Absent) };
    let in_yml = a.file == "settings.yml";
    if in_yml && !shared {
        return Ok(Unset::InSettingsYml);
    }
    if in_yml {
        let cwd = cfg.cwd.to_string_lossy();
        if let Some(why) = shared_write_refusal(cfg, scope, &cwd)? {
            return Err(Fail::Restricted(why));
        }
    }
    update_settings(scope, in_yml, |raw| {
        match raw.get_mut("subscriptions") {
            Some(Js::Obj(subs)) => {
                subs.remove(name);
                if subs.is_empty() {
                    raw.remove("subscriptions");
                }
            }
            // `delete` on a list leaves a hole, which YAML.stringify skips;
            // with none left, `Object.keys` is empty.
            Some(Js::Arr(list)) => {
                if let Some(i) = array_index(name).filter(|i| *i < list.len()) {
                    list.remove(i);
                }
                if list.is_empty() {
                    raw.remove("subscriptions");
                }
            }
            _ => {}
        }
        Ok(())
    })?;
    Ok(Unset::Removed)
}

// ─────────────────────────────── the handlers' plumbing ───────────────────────────────

/// Runs a scope command (init, alias, inbox, done) to its exit code. A
/// `Fail::Error` or `Restricted` that reaches here is what yargs' fail
/// handler prints for a thrown Error: the message, exit 1. A hand-back from
/// another module's helper is passed on.
pub fn serve(command: impl FnOnce() -> Result<i32, Fail>) -> ! {
    match command() {
        Ok(code) => out::exit(code),
        Err(f) => exit_with(f),
    }
}

/// A failure as the handler's end: the message, exit 1; a hand-back made by
/// another module's helper is passed on.
pub fn exit_with(f: Fail) -> ! {
    match f {
        Fail::HandBack => out::hand_back(),
        Fail::Error(m) | Fail::Restricted(m) => {
            out::err(&m);
            out::exit(1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dirnames_as_node() {
        for (p, d) in [("/a/b", "/a"), ("/a/b/", "/a"), ("/a", "/"), ("/", "/"), ("a", "."), ("", "."), ("a/b", "a"), ("//a", "//"), ("/a//b", "/a/"), ("a/b//", "a"), ("a\\b", ".")] {
            assert_eq!(dirname_as(p, false), d, "{p}");
        }
        // bun's path.win32.dirname (more in nodepath.rs' corpus).
        for (p, d) in [("C:\\s\\outbox\\x.yml.lock", "C:\\s\\outbox"), ("C:\\s", "C:\\"), ("C:\\", "C:\\"), ("\\\\srv\\shr\\a", "\\\\srv\\shr\\"), ("a/b", "a"), ("a\\b", "a")] {
            assert_eq!(dirname_as(p, true), d, "{p}");
        }
        // `dirname` is path.win32's on Windows: told apart by a backslash
        // (both flavours give "/a" for "/a/b").
        assert_eq!(dirname("a\\b") == "a", nodepath::WIN);
    }

    /// `"~/x".replace(/^~(?=\/|$)/, home)` as bun gives it.
    #[test]
    fn replacement_patterns() {
        for (home, rest, want) in [("/h", "/x", "/h"), ("/h$$", "/x", "/h$"), ("/a$&b", "/x", "/a~b"), ("/a$`b", "/x", "/ab"), ("/a$'b", "/x", "/a/xb"), ("/a$1$<n>$", "/x", "/a$1$<n>$")] {
            assert_eq!(js_replacement(home, "~", rest), want, "{home}");
        }
    }

    #[test]
    fn leading_comments_as_scope_ts() {
        assert_eq!(leading_comments("# a\n#b\n\nx: 1\n"), "# a\n#b\n");
        assert_eq!(leading_comments("# a\n\n\n"), "# a\n");
        assert_eq!(leading_comments("# a"), "# a\n");
        assert_eq!(leading_comments("\n# a\n"), "");
        assert_eq!(leading_comments("x: 1\n# a\n"), "");
        assert_eq!(leading_comments("# a\r\n \t\n# b\r\nx"), "# a\r\n \t\n# b\r\n");
        assert_eq!(leading_comments(""), "");
        assert_eq!(leading_comments(SETTINGS), SETTINGS);
    }
}
