//! What ts/profiles.ts writes: profiles.json (`save`, `addProfile`,
//! `setCookie`, `setUserCookie`, `removeProfile`), the workspace lockfiles
//! (`useProfile`, `writeLockfile`), env files (`saveToEnvFile`), and
//! ts/cli.ts `ensureSlackCliDir`; with `listProfiles`, which the writers'
//! commands print from. config.rs reads the same files for a token.
//!
//! A failure is reported as bun's `fs` words it (`EACCES: permission
//! denied, open '<path>'`), exit 1, wherever it happens: the files written
//! before it stay written, as they do in the TypeScript.

use crate::{cli, js};
use serde_json::{Map, Value};
use std::io::Write;
use std::path::{Path, PathBuf};

/// Names a JavaScript object answers to without having them: `name in obj`
/// is true for them, and `obj[name] = v` on `__proto__` sets the prototype.
const PROTO_KEYS: &[&str] = &[
    "__proto__", "constructor", "hasOwnProperty", "isPrototypeOf", "propertyIsEnumerable", "toLocaleString",
    "toString", "valueOf", "__defineGetter__", "__defineSetter__", "__lookupGetter__", "__lookupSetter__",
];

pub fn proto_key(name: &str) -> bool {
    PROTO_KEYS.contains(&name)
}

/// `${obj[name]}` for a plain object that has no key `name` of its own: the
/// member every object inherits under that name (Object.prototype, its
/// constructor or a method), as a template literal writes it in bun.
pub fn inherited_member(name: &str) -> Option<String> {
    match name {
        "__proto__" => Some("[object Object]".into()),
        "constructor" => Some("function Object() { [native code] }".into()),
        n if proto_key(n) => Some(format!("function {n}() {{ [native code] }}")),
        _ => None,
    }
}

/// What JavaScriptCore throws when a property is set on a primitive
/// (strict mode: the TypeScript's modules are).
const READONLY: &str = "Attempted to assign to readonly property.";

/// Node's description of an errno, as its fs errors spell it.
fn describe(e: &std::io::Error) -> (String, &'static str) {
    #[cfg(unix)]
    const TEXTS: &[(&str, &str)] = &[
        ("EACCES", "permission denied"), ("EPERM", "operation not permitted"), ("ENOENT", "no such file or directory"),
        ("EEXIST", "file already exists"), ("ENOTDIR", "not a directory"), ("EISDIR", "illegal operation on a directory"),
        ("ENOSPC", "no space left on device"), ("EDQUOT", "disk quota exceeded"), ("EROFS", "read-only file system"),
        ("EIO", "i/o error"), ("ENAMETOOLONG", "name too long"), ("ELOOP", "too many symbolic links encountered"),
        ("EBUSY", "resource busy or locked"), ("EMFILE", "too many open files"), ("EFBIG", "file too large"),
    ];
    #[cfg(not(unix))]
    const TEXTS: &[(&str, &str)] = WINDOWS_TEXTS;
    let code = errno_code(e);
    let text = TEXTS.iter().find(|(c, _)| *c == code).map_or("unknown error", |(_, t)| t);
    (code, text)
}

/// What Node's (libuv's) errors on Windows are called and say, for the
/// codes `WINDOWS_CODES` gives.
#[cfg_attr(unix, allow(dead_code))]
const WINDOWS_TEXTS: &[(&str, &str)] = &[
    ("EACCES", "permission denied"), ("EPERM", "operation not permitted"), ("ENOENT", "no such file or directory"),
    ("EEXIST", "file already exists"), ("ENOTDIR", "not a directory"), ("EISDIR", "illegal operation on a directory"),
    ("ENOSPC", "no space left on device"), ("EROFS", "read-only file system"), ("EIO", "i/o error"),
    ("ENAMETOOLONG", "name too long"), ("ELOOP", "too many symbolic links encountered"), ("EBUSY", "resource busy or locked"),
    ("EMFILE", "too many open files"), ("ENOTEMPTY", "directory not empty"), ("EXDEV", "cross-device link not permitted"),
    ("EINVAL", "invalid argument"),
];

/// libuv's uv_translate_sys_error for the Windows (Win32) errors a file
/// operation gives, which Node and bun name their errors by: a denied
/// access is EPERM there, a bad name or a missing drive ENOENT.
const WINDOWS_CODES: &[(i32, &str)] = &[
    (2, "ENOENT"), (3, "ENOENT"), (15, "ENOENT"), (123, "ENOENT"), (161, "ENOENT"), (267, "ENOENT"),
    (5, "EPERM"), (1314, "EPERM"), (998, "EACCES"), (1920, "EACCES"), (80, "EEXIST"), (183, "EEXIST"),
    (32, "EBUSY"), (33, "EBUSY"), (112, "ENOSPC"), (39, "ENOSPC"), (82, "ENOSPC"), (19, "EROFS"),
    (206, "ENAMETOOLONG"), (4, "EMFILE"), (145, "ENOTEMPTY"), (17, "EXDEV"), (1921, "ELOOP"), (1, "EISDIR"),
    (87, "EINVAL"), (13, "EINVAL"), (29, "EIO"), (30, "EIO"), (31, "EIO"), (23, "EIO"), (110, "EIO"), (1117, "EIO"),
];

/// The libuv name of a Windows error code, `UNKNOWN` for the others.
fn windows_code(raw: Option<i32>) -> &'static str {
    raw.and_then(|n| WINDOWS_CODES.iter().find(|(k, _)| *k == n)).map_or("UNKNOWN", |(_, name)| name)
}

fn errno_code(e: &std::io::Error) -> String {
    #[cfg(unix)]
    {
        const CODES: &[(i32, &str)] = &[
            (libc::EACCES, "EACCES"), (libc::EPERM, "EPERM"), (libc::ENOENT, "ENOENT"), (libc::EEXIST, "EEXIST"),
            (libc::ENOTDIR, "ENOTDIR"), (libc::EISDIR, "EISDIR"), (libc::ENOSPC, "ENOSPC"), (libc::EDQUOT, "EDQUOT"),
            (libc::EROFS, "EROFS"), (libc::EIO, "EIO"), (libc::ENAMETOOLONG, "ENAMETOOLONG"), (libc::ELOOP, "ELOOP"),
            (libc::EBUSY, "EBUSY"), (libc::EMFILE, "EMFILE"), (libc::EFBIG, "EFBIG"),
        ];
        if let Some((_, name)) = e.raw_os_error().and_then(|n| CODES.iter().find(|(k, _)| *k == n)) {
            return (*name).to_string();
        }
    }
    if cfg!(windows) { windows_code(e.raw_os_error()) } else { "UNKNOWN" }.to_string()
}

/// The error bun's fs functions throw: `CODE: text, syscall 'path'`
/// (`write` and `read` name no path).
pub fn fs_message(e: &std::io::Error, syscall: &str, path: Option<&Path>) -> String {
    let (code, text) = describe(e);
    match path {
        Some(p) => format!("{code}: {text}, {syscall} '{}'", p.display()),
        None => format!("{code}: {text}, {syscall}"),
    }
}

/// A file-system step's outcome: a failure is the command's error, in bun's
/// words. A directory where a file is read or opened is EISDIR there, on
/// Windows too (where the open fails first).
fn step<T>(r: std::io::Result<T>, syscall: &str, path: Option<&Path>) -> T {
    match r {
        Ok(v) => v,
        Err(e) => match path {
            Some(p) if cfg!(windows) && crate::settings::is_dir_read(&e, &p.to_string_lossy()) => {
                cli::fail(&format!("EISDIR: illegal operation on a directory, {syscall} '{}'", p.display()))
            }
            _ => cli::fail(&fs_message(&e, syscall, path)),
        },
    }
}

/// `existsSync`: follows symlinks; anything it cannot stat does not exist.
pub fn exists(path: &Path) -> bool {
    path.exists()
}

/// bun 1.4.0's `mkdirSync(dir, { recursive: true })` on Windows, before it
/// makes anything, as measured on windows-latest: `Ok` where it goes on as
/// elsewhere; `Err(Some(message))`, the error it throws (EEXIST for `.` and
/// `..`, where it should do nothing; ENOTDIR where a folder on the way is a
/// file); `Err(None)` where what it does is not known (`.` or `..` among
/// other names, which it throws ENOENT for with no path, a trailing
/// separator, a drive's root, an ancestor that cannot be read).
pub fn bun_mkdir_on_windows(dir: &str) -> Result<(), Option<String>> {
    if !cfg!(windows) {
        return Ok(());
    }
    if dir == "." || dir == ".." {
        return Err(Some(format!("EEXIST: file already exists, mkdir '{dir}'")));
    }
    if dir.is_empty() || dir.ends_with(['/', '\\']) || dir.split(['/', '\\']).any(|c| c == "." || c == "..") {
        return Err(None);
    }
    let whole = Path::new(dir);
    let mut p = whole;
    loop {
        match std::fs::metadata(p) {
            Ok(m) if m.is_dir() => return Ok(()),
            // The folder itself a file: EEXIST, as elsewhere.
            Ok(_) if p == whole => return Ok(()),
            Ok(_) => return Err(Some(format!("ENOTDIR: not a directory, mkdir '{dir}'"))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => match p.parent() {
                Some(up) if !up.as_os_str().is_empty() => p = up,
                _ => return Ok(()),
            },
            Err(_) => return Err(None),
        }
    }
}

/// `mkdirSync(dir, { recursive: true })`. On Windows, what bun 1.4.0
/// throws there (bun_mkdir_on_windows); a form it was not measured on is
/// made as everywhere else.
pub fn mkdir_p(dir: &Path) {
    if let Err(Some(message)) = bun_mkdir_on_windows(&dir.to_string_lossy()) {
        cli::fail(&message);
    }
    step(std::fs::create_dir_all(dir), "mkdir", Some(dir))
}

/// `chmodSync(path, mode)`; nothing on Windows, where the TypeScript skips it.
fn chmod(path: &Path, mode: u32) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        step(std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)), "chmod", Some(path))
    }
    #[cfg(not(unix))]
    let _ = (path, mode);
}

/// `writeFileSync(path, text, { mode })`: a new file gets `mode` (0o666 without
/// one) less the umask; an existing one keeps its own.
pub fn write(path: &Path, text: &str, mode: Option<u32>) {
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    if let Some(m) = mode {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(m);
    }
    #[cfg(not(unix))]
    let _ = mode;
    let mut file = match opts.open(path) {
        Ok(f) => f,
        // On Windows bun opens a directory and its write fails: no path.
        Err(e) if cfg!(windows) && crate::settings::is_dir_read(&e, &path.to_string_lossy()) => cli::fail("EISDIR: illegal operation on a directory, write"),
        Err(e) => step(Err(e), "open", Some(path)),
    };
    if let Err(e) = file.write_all(text.as_bytes()) {
        cli::fail(&fs_message(&e, "write", None));
    }
}

/// `readFileSync(path, "utf8")`: invalid UTF-8 becomes U+FFFD; a BOM stays.
/// A directory is bun's EISDIR, which names no path.
fn read_text(path: &Path) -> String {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) if crate::settings::is_dir_read(&e, &path.to_string_lossy()) => cli::fail("EISDIR: illegal operation on a directory, read"),
        Err(e) => cli::fail(&fs_message(&e, "open", Some(path))),
    };
    String::from_utf8_lossy(&bytes).into_owned()
}

/// `path.dirname(path)` for the paths written here, which have a parent.
fn dirname(path: &Path) -> &Path {
    path.parent().unwrap_or(path)
}

/// ts/profiles.ts readLockfile.
pub fn read_lockfile(path: &Path) -> Option<String> {
    if !exists(path) {
        return None;
    }
    let text = std::fs::read(path).ok()?;
    let text = String::from_utf8_lossy(&text);
    let t = js::trim(&text);
    (!t.is_empty()).then(|| t.to_string())
}

/// ts/profiles.ts writeLockfile: the directory, a `.gitignore` of `*` unless
/// there is one, then the name.
pub fn write_lockfile(path: &Path, name: &str) {
    let dir = dirname(path);
    mkdir_p(dir);
    let gi = dir.join(".gitignore");
    if !exists(&gi) {
        write(&gi, "*\n", None);
    }
    write(path, &format!("{name}\n"), None)
}

/// ts/cli.ts ensureSlackCliDir.
pub fn ensure_slack_cli_dir(dir: &Path) {
    mkdir_p(dir);
    let gi = dir.join(".gitignore");
    if !exists(&gi) {
        write(&gi, "*\n", None);
    }
}

/// `str.trimEnd()`.
fn trim_end(s: &str) -> &str {
    s.trim_end_matches(js::is_space)
}

/// ts/profiles.ts saveToEnvFile: each `KEY=value` replaces the first line
/// that (trimmed) starts with `KEY=` or `KEY =`, or is added at the end; the
/// file is 0600 before and after.
pub fn save_to_env_file(path: &Path, updates: &[(&str, &str)]) {
    mkdir_p(dirname(path));
    let content = if exists(path) { read_text(path) } else { String::new() };
    let mut lines: Vec<String> = if content.is_empty() { Vec::new() } else { content.split('\n').map(str::to_string).collect() };
    for (key, value) in updates {
        let (eq, spaced) = (format!("{key}="), format!("{key} ="));
        let line = format!("{key}={value}");
        match lines.iter().position(|l| {
            let t = js::trim(l);
            t.starts_with(&eq) || t.starts_with(&spaced)
        }) {
            Some(i) => lines[i] = line,
            None => lines.push(line),
        }
    }
    if exists(path) {
        chmod(path, 0o600);
    }
    write(path, &format!("{}\n", trim_end(&lines.join("\n"))), Some(0o600));
    chmod(path, 0o600)
}

/// `path.resolve(p)`: against the working directory, with `.` and `..`
/// taken away by the letter, as Node does it, without looking at the file
/// system. On Windows `path.win32.resolve`, which is `None` for a path that
/// needs more than the working directory (a drive-relative `D:x`, see
/// nodepath::resolve); on Linux and macOS never `None`.
pub fn resolve(cwd: &Path, p: &str) -> Option<String> {
    resolve_as(cwd, p, crate::nodepath::WIN)
}

/// `path.resolve(p)`, always answered. Where `resolve` gives `None` on
/// Windows: a drive-relative `D:x` against that drive's own
/// working directory (`process.env["=D:"]`, else its root; the working
/// directory itself on the same drive), and a device path normalized.
pub fn resolve_path(cwd: &Path, p: &str) -> String {
    if let Some(r) = resolve(cwd, p) {
        return r;
    }
    let cwd = cwd.to_string_lossy();
    let b = p.as_bytes();
    if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        let drive = &p[..2];
        let base = if cwd.get(..2).is_some_and(|d| d.eq_ignore_ascii_case(drive)) {
            cwd.into_owned()
        } else {
            std::env::var(format!("={}", drive.to_ascii_uppercase())).ok().filter(|v| v.len() >= 3 && v[..2].eq_ignore_ascii_case(drive)).unwrap_or_else(|| format!("{drive}\\"))
        };
        let rest = &p[2..];
        return crate::nodepath::resolve(&base, if rest.is_empty() { "." } else { rest }).unwrap_or_else(|| crate::nodepath::normalize(&format!("{base}\\{rest}")));
    }
    crate::nodepath::normalize(p)
}

fn resolve_as(cwd: &Path, p: &str, win: bool) -> Option<String> {
    if win {
        return crate::nodepath::resolve(cwd.to_str()?, p);
    }
    let joined = if p.starts_with('/') { p.to_string() } else { format!("{}/{p}", cwd.display()) };
    let mut parts: Vec<&str> = Vec::new();
    for seg in joined.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            s => parts.push(s),
        }
    }
    Some(format!("/{}", parts.join("/")))
}

/// How JavaScriptCore's JSON.parse words what it cannot read, for the
/// common cases.
fn json_error(text: &str) -> String {
    let t = text.trim_start_matches([' ', '\t', '\n', '\r']);
    match t.chars().next() {
        None => "JSON Parse error: Unexpected EOF".into(),
        Some(c) if c.is_ascii_alphabetic() => {
            let word: String = t.chars().take_while(|c| c.is_ascii_alphanumeric()).collect();
            format!("JSON Parse error: Unexpected identifier \"{word}\"")
        }
        Some(c) => format!("JSON Parse error: Unrecognized token '{c}'"),
    }
}

/// ts/profiles.ts isReadonlyProfile: `readonly` present and not null or false.
pub fn is_readonly(profile: &Map<String, Value>) -> bool {
    !matches!(profile.get("readonly"), None | Some(Value::Null) | Some(Value::Bool(false)))
}

/// One entry of ts/profiles.ts listProfiles.
pub struct Listed {
    pub name: String,
    /// The profile, with its effective cookie.
    pub profile: Map<String, Value>,
    pub current: bool,
}

/// profiles.json as `load()` returns it: the parsed file, or
/// `{ profiles: {} }` when there is none.
pub struct Store {
    path: PathBuf,
    value: Map<String, Value>,
}

impl Store {
    /// `home` is `process.env.HOME || homedir()`. A file that cannot be read
    /// is bun's error; one that is not JSON, JSON.parse's (in
    /// JavaScriptCore's words for the common cases); one that is not an
    /// object holding a `profiles` object, an error of this binary's own
    /// (what the TypeScript then does depends on the command and the shape).
    pub fn load(home: &Path) -> Store {
        let path = home.join(".config").join("slack-cli").join("profiles.json");
        let value = if exists(&path) {
            let text = read_text(&path);
            let Some(v) = crate::browser::js_json_parse(&text, &|_| "\u{FFFD}".to_string()) else { cli::fail(&json_error(&text)) };
            match v {
                Value::Object(m) if matches!(m.get("profiles"), Some(Value::Object(_))) => m,
                _ => cli::fail(&format!("{} is not a profiles file: it must be a JSON object with a \"profiles\" object", path.display())),
            }
        } else {
            let mut m = Map::new();
            m.insert("profiles".into(), Value::Object(Map::new()));
            m
        };
        Store { path, value }
    }

    fn profiles(&self) -> &Map<String, Value> {
        match self.value.get("profiles") {
            Some(Value::Object(p)) => p,
            _ => unreachable!("checked by load"),
        }
    }

    fn profiles_mut(&mut self) -> &mut Map<String, Value> {
        match self.value.get_mut("profiles") {
            Some(Value::Object(p)) => p,
            _ => unreachable!("checked by load"),
        }
    }

    /// `name in store.profiles`: a profile of that name, or a member every
    /// object inherits (`toString`, `__proto__`, …).
    pub fn has(&self, name: &str) -> bool {
        self.profiles().contains_key(name) || proto_key(name)
    }

    /// ts/profiles.ts cookieFor, for a profile of the store's own.
    fn cookie_for(&self, name: &str) -> Option<String> {
        let profile = self.profiles().get(name)?;
        if let Some(Value::String(c)) = profile.get("cookie").filter(|c| js::truthy(Some(c))) {
            return Some(c.clone());
        }
        let identity = profile.get("identity").filter(|i| js::truthy(Some(i)))?;
        let users = js::get(self.value.get("users"), &js::to_string(Some(identity)));
        js::get(users, "cookie").and_then(Value::as_str).map(str::to_string)
    }

    /// ts/profiles.ts listProfiles. `current` is the local lockfile's name,
    /// else the global one's.
    pub fn list(&self, current: Option<&str>) -> Vec<Listed> {
        js::key_order(self.profiles())
            .into_iter()
            .map(|name| {
                let mut profile = match &self.profiles()[name.as_str()] {
                    Value::Object(p) => p.clone(),
                    _ => Map::new(),
                };
                if let Some(c) = self.cookie_for(name).filter(|c| !c.is_empty()) {
                    profile.insert("cookie".into(), Value::String(c));
                }
                Listed { name: name.clone(), profile, current: current == Some(name.as_str()) }
            })
            .collect()
    }

    /// `store.users ??= {}`, then `{ ...(store.users[identity] ?? {}) }`, as
    /// JavaScript spreads it: an object's own keys, a string's characters
    /// and an array's elements by index, nothing for the rest (an inherited
    /// member among them). `Err` is the TypeError of a `users` that is not
    /// an object, which the assignment after it throws.
    fn user_entry(&mut self, identity: &str) -> Result<Map<String, Value>, &'static str> {
        if matches!(self.value.get("users"), None | Some(Value::Null)) {
            self.value.insert("users".into(), Value::Object(Map::new()));
        }
        let prev = match self.value.get("users") {
            Some(Value::Object(users)) => users.get(identity),
            Some(Value::Array(a)) => js::is_index_key(identity).then(|| identity.parse::<usize>().ok().and_then(|i| a.get(i))).flatten(),
            _ => return Err(READONLY),
        };
        let mut entry = Map::new();
        match prev {
            Some(Value::Object(u)) => entry = u.clone(),
            Some(Value::String(s)) => {
                for (i, unit) in s.encode_utf16().enumerate() {
                    entry.insert(i.to_string(), Value::String(String::from_utf16_lossy(&[unit])));
                }
            }
            Some(Value::Array(a)) => {
                for (i, v) in a.iter().enumerate() {
                    entry.insert(i.to_string(), v.clone());
                }
            }
            _ => {}
        }
        Ok(entry)
    }

    /// `store.users[identity] = entry`: on an array, an index sets an
    /// element (JSON.stringify writes no other key of one); `__proto__`
    /// that is not a key of its own sets the prototype, which JSON.stringify
    /// does not write.
    fn set_user(&mut self, identity: &str, entry: Map<String, Value>) {
        match self.value.get_mut("users") {
            Some(Value::Object(users)) => {
                if identity != "__proto__" || users.contains_key(identity) {
                    users.insert(identity.to_string(), Value::Object(entry));
                }
            }
            Some(Value::Array(a)) => {
                if let Some(i) = js::is_index_key(identity).then(|| identity.parse::<usize>().ok()).flatten() {
                    if a.len() <= i {
                        a.resize(i + 1, Value::Null);
                    }
                    a[i] = Value::Object(entry);
                }
            }
            _ => {}
        }
    }

    /// ts/profiles.ts addProfile, without the save: a profile that belongs to
    /// an identity keeps its cookie at the identity, once. `Err` is the
    /// TypeError it throws.
    pub fn add(&mut self, name: &str, mut profile: Map<String, Value>) -> Result<(), &'static str> {
        let identity = profile.get("identity").filter(|v| js::truthy(Some(v))).cloned();
        let cookie = profile.get("cookie").filter(|v| js::truthy(Some(v))).cloned();
        if let (Some(identity), Some(cookie)) = (identity, cookie) {
            let identity = js::to_string(Some(&identity));
            let mut entry = self.user_entry(&identity)?;
            entry.insert("cookie".into(), cookie);
            self.set_user(&identity, entry);
            profile.shift_remove("cookie");
        }
        // `store.profiles.__proto__ = profile` sets the prototype, unless
        // the file has a key of that name.
        if name != "__proto__" || self.profiles().contains_key(name) {
            self.profiles_mut().insert(name.to_string(), Value::Object(profile));
        }
        Ok(())
    }

    /// ts/profiles.ts setCookie, without the save. `Err` is the error it
    /// throws.
    pub fn set_cookie(&mut self, name: &str, cookie: &str) -> Result<(), String> {
        let profile = match self.profiles().get(name) {
            Some(p) => p.clone(),
            // An inherited member is truthy and has no `identity`: the
            // cookie is set on it, where JSON.stringify never writes it.
            None if proto_key(name) => return Ok(()),
            None => return Err(format!("Profile not found: {name}")),
        };
        if !js::truthy(Some(&profile)) {
            return Err(format!("Profile not found: {name}"));
        }
        let identity = js::get(Some(&profile), "identity").filter(|v| js::truthy(Some(v))).map(|v| js::to_string(Some(v)));
        match identity {
            Some(identity) => {
                let mut entry = self.user_entry(&identity).map_err(str::to_string)?;
                entry.insert("cookie".into(), Value::String(cookie.to_string()));
                self.set_user(&identity, entry);
            }
            None => match self.profiles_mut().get_mut(name) {
                Some(Value::Object(p)) => {
                    p.insert("cookie".into(), Value::String(cookie.to_string()));
                }
                // An array takes the key, but JSON.stringify does not write it.
                Some(Value::Array(_)) => {}
                _ => return Err(READONLY.into()),
            },
        }
        Ok(())
    }

    /// ts/profiles.ts setUserCookie, without the save.
    pub fn set_user_cookie(&mut self, identity: &str, cookie: &str, source: Option<&str>) -> Result<(), &'static str> {
        let mut entry = self.user_entry(identity)?;
        entry.insert("cookie".into(), Value::String(cookie.to_string()));
        if let Some(s) = source.filter(|s| !s.is_empty()) {
            entry.insert("source".into(), Value::String(s.to_string()));
        }
        self.set_user(identity, entry);
        Ok(())
    }

    /// ts/profiles.ts setReadonly: `readonly: true` (on) or no `readonly` at
    /// all (off), every other field as it was; written atomically (a temp
    /// file renamed over), mode 0600. Only a profile of the file's own
    /// (`Object.hasOwn`) is one; a profile that is not an object cannot
    /// carry the flag.
    pub fn set_readonly(&mut self, name: &str, on: bool) {
        match self.profiles_mut().get_mut(name) {
            None => cli::fail(&format!("Profile not found: {name}")),
            Some(Value::Object(p)) => {
                if on {
                    p.insert("readonly".into(), Value::Bool(true));
                } else {
                    p.shift_remove("readonly");
                }
            }
            Some(Value::Null) => cli::fail(&format!("null is not an object (evaluating '{}')", if on { "profile.readonly = true" } else { "delete profile.readonly" })),
            Some(_) if on => cli::fail("Attempted to assign to readonly property."),
            Some(_) => {}
        }
        let text = format!("{}\n", js::stringify_pretty(&Value::Object(self.value.clone())));
        if let Err(crate::scope::Fail::Error(m) | crate::scope::Fail::Restricted(m)) = crate::scope::atomic_write(&self.path.to_string_lossy(), &text) {
            cli::fail(&m)
        }
    }

    /// `delete store.profiles[name]`; the other names keep their order (an
    /// inherited member is no key, so nothing goes).
    pub fn remove(&mut self, name: &str) {
        self.profiles_mut().shift_remove(name);
    }

    /// ts/profiles.ts save: `JSON.stringify(store, null, 2)`, 0600 before
    /// and after the write.
    pub fn save(&self) {
        mkdir_p(dirname(&self.path));
        if exists(&self.path) {
            chmod(&self.path, 0o600);
        }
        write(&self.path, &format!("{}\n", js::stringify_pretty(&Value::Object(self.value.clone()))), Some(0o600));
        chmod(&self.path, 0o600)
    }

    #[cfg(test)]
    fn text(&self) -> String {
        js::stringify_pretty(&Value::Object(self.value.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn store(v: Value) -> Store {
        let Value::Object(value) = v else { panic!() };
        Store { path: PathBuf::from("/nonexistent/profiles.json"), value }
    }

    fn obj(v: Value) -> Map<String, Value> {
        let Value::Object(m) = v else { panic!() };
        m
    }

    #[test]
    fn resolve_is_node_path_resolve() {
        let cwd = Path::new("/home/u/work");
        let resolve = |cwd: &Path, p: &str| resolve_as(cwd, p, false).unwrap();
        assert_eq!(resolve(cwd, "x"), "/home/u/work/x");
        assert_eq!(resolve(cwd, ""), "/home/u/work");
        assert_eq!(resolve(cwd, "."), "/home/u/work");
        assert_eq!(resolve(cwd, "../a//b/./c/"), "/home/u/a/b/c");
        assert_eq!(resolve(cwd, "/x/../../.."), "/");
        assert_eq!(resolve(cwd, "/"), "/");
        assert_eq!(resolve(cwd, ".env.local"), "/home/u/work/.env.local");
        // On Windows: path.win32.resolve, and what needs more than the working directory.
        let cwd = Path::new("C:\\Users\\alice\\work");
        assert_eq!(resolve_as(cwd, "../a//b/./c/", true).as_deref(), Some("C:\\Users\\alice\\a\\b\\c"));
        assert_eq!(resolve_as(cwd, ".", true).as_deref(), Some("C:\\Users\\alice\\work"));
        assert_eq!(resolve_as(cwd, "/x", true).as_deref(), Some("C:\\x"));
        assert_eq!(resolve_as(cwd, "D:x", true), None);
    }

    /// A Windows error is named as libuv names it, and said as Node says it.
    #[test]
    fn windows_errors_are_named_as_libuv_names_them() {
        assert_eq!(windows_code(Some(2)), "ENOENT");
        assert_eq!(windows_code(Some(3)), "ENOENT");
        assert_eq!(windows_code(Some(5)), "EPERM");
        assert_eq!(windows_code(Some(183)), "EEXIST");
        assert_eq!(windows_code(Some(32)), "EBUSY");
        assert_eq!(windows_code(Some(145)), "ENOTEMPTY");
        assert_eq!(windows_code(Some(9999)), "UNKNOWN");
        assert_eq!(windows_code(None), "UNKNOWN");
        for (_, name) in WINDOWS_CODES {
            assert!(WINDOWS_TEXTS.iter().any(|(c, _)| c == name), "{name} has no text");
        }
    }

    #[test]
    fn add_hoists_an_identity_cookie() {
        let mut s = store(json!({ "profiles": { "a": { "token": "xoxp-a" } }, "users": null }));
        s.add("b", obj(json!({ "token": "xoxc-b", "cookie": "xoxd-b", "identity": "me@x" }))).unwrap();
        assert_eq!(
            s.text(),
            js::stringify_pretty(&json!({ "profiles": { "a": { "token": "xoxp-a" }, "b": { "token": "xoxc-b", "identity": "me@x" } }, "users": { "me@x": { "cookie": "xoxd-b" } } }))
        );
        // Replacing a profile keeps its place.
        s.add("a", obj(json!({ "token": "xoxp-new" }))).unwrap();
        assert!(s.text().find("xoxp-new").unwrap() < s.text().find("xoxc-b").unwrap());
        // `profiles.__proto__ = …` sets the prototype: nothing is saved.
        let before = s.text();
        s.add("__proto__", Map::new()).unwrap();
        assert_eq!(s.text(), before);
    }

    #[test]
    fn cookies_and_removal() {
        let mut s = store(json!({ "profiles": { "a": { "token": "t", "identity": "me" }, "b": { "token": "u" }, "c": { "token": "v" } }, "users": { "me": { "source": "x", "cookie": "old" } } }));
        s.set_cookie("a", "new").unwrap();
        s.set_cookie("b", "own").unwrap();
        assert_eq!(s.set_cookie("z", "x"), Err("Profile not found: z".to_string()));
        s.set_user_cookie("you", "c2", Some("chrome:Default")).unwrap();
        s.remove("a");
        assert_eq!(
            s.text(),
            js::stringify_pretty(&json!({ "profiles": { "b": { "token": "u", "cookie": "own" }, "c": { "token": "v" } }, "users": { "me": { "source": "x", "cookie": "new" }, "you": { "cookie": "c2", "source": "chrome:Default" } } }))
        );
        let listed = s.list(Some("c"));
        assert_eq!(listed.iter().map(|l| (l.name.as_str(), l.current)).collect::<Vec<_>>(), [("b", false), ("c", true)]);
        assert_eq!(listed[0].profile.get("cookie"), Some(&json!("own")));
    }

    #[test]
    fn odd_shapes_as_javascript_has_them() {
        let mut s = store(json!({ "profiles": { "n": 5, "a": [1], "z": 0 }, "users": { "s": "ab", "l": [7] } }));
        assert_eq!(s.set_cookie("n", "c"), Err(READONLY.to_string()));
        assert_eq!(s.set_cookie("z", "c"), Err("Profile not found: z".to_string()));
        assert_eq!(s.set_cookie("a", "c"), Ok(()));
        assert_eq!(s.set_cookie("toString", "c"), Ok(()));
        s.set_user_cookie("s", "c", None).unwrap();
        s.set_user_cookie("l", "c", None).unwrap();
        s.set_user_cookie("__proto__", "c", None).unwrap();
        assert_eq!(
            s.text(),
            js::stringify_pretty(&json!({ "profiles": { "n": 5, "a": [1], "z": 0 }, "users": { "s": { "0": "a", "1": "b", "cookie": "c" }, "l": { "0": 7, "cookie": "c" } } }))
        );
        let mut t = store(json!({ "profiles": {}, "users": 5 }));
        assert_eq!(t.set_user_cookie("me", "c", None), Err(READONLY));
        let mut u = store(json!({ "profiles": {}, "users": [] }));
        u.set_user_cookie("1", "c", None).unwrap();
        u.set_user_cookie("me", "c", None).unwrap();
        assert_eq!(u.text(), js::stringify_pretty(&json!({ "profiles": {}, "users": [null, { "cookie": "c" }] })));
        assert_eq!(inherited_member("constructor").as_deref(), Some("function Object() { [native code] }"));
        assert_eq!(inherited_member("valueOf").as_deref(), Some("function valueOf() { [native code] }"));
        assert_eq!(inherited_member("x"), None);
    }

    #[test]
    fn list_shows_the_identity_cookie() {
        let s = store(json!({ "profiles": { "2": { "token": "t", "identity": "me" }, "1": { "token": "u", "cookie": "" } }, "users": { "me": { "cookie": "shared" } } }));
        let listed = s.list(None);
        assert_eq!(listed.iter().map(|l| l.name.as_str()).collect::<Vec<_>>(), ["1", "2"]);
        assert_eq!(listed[0].profile.get("cookie"), Some(&json!("")));
        assert_eq!(listed[1].profile.get("cookie"), Some(&json!("shared")));
        assert!(s.has("toString") && s.has("__proto__") && s.has("1") && !s.has("3"));
    }
}
