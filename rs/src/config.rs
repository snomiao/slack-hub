//! Where the TypeScript finds its configuration and credentials: the
//! environment after the dotenv files (ts/cli.ts loadDotenvFiles), profiles.json
//! and the workspace lockfiles (ts/profiles.ts), and the `.slack-hub/` scope
//! (ts/scope.ts).
//!
//! A state the TypeScript fails on (a profiles.json that is not JSON, once a
//! profile is asked for; a lockfile that is a directory) ends the command with the message its
//! runtime gives, exit 1. What only bun reads (bunfig.toml, BUN_OPTIONS) is
//! not read here: it configures bun, which does not run. settings.yml is
//! rs/src/settings.rs's.

use crate::dotenv::{self, cli_line as env_line};
use crate::js;
use crate::project_env::{self, ProjectEnv};
use serde_json::{Map, Value};
use std::cell::{Cell, OnceCell, RefCell};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// `process.env`: the environment, then the dotenv files' values for keys it
/// did not have. A clone is `{ ...process.env }`.
#[derive(Clone)]
pub struct Env {
    vars: Vec<(String, String)>,
}

impl Env {
    /// Whether both hold the same variables.
    pub fn equals(&self, other: &Env) -> bool {
        self.vars == other.vars
    }

    fn from_process() -> Env {
        Env {
            vars: std::env::vars_os()
                .map(|(k, v)| (k.to_string_lossy().into_owned(), v.to_string_lossy().into_owned()))
                .collect(),
        }
    }

    fn same(a: &str, b: &str) -> bool {
        if cfg!(windows) { a.eq_ignore_ascii_case(b) } else { a == b }
    }

    /// `process.env[key]`.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.vars.iter().find(|(k, _)| Env::same(k, key)).map(|(_, v)| v.as_str())
    }

    /// `process.env[key]` when it is truthy (set and not empty).
    pub fn truthy(&self, key: &str) -> Option<&str> {
        self.get(key).filter(|v| !v.is_empty())
    }

    /// `key in process.env`: inherited Object.prototype members count as
    /// present, and so does `TZ` under bun, set or not: ts/cli.ts's dotenv
    /// files never set it.
    fn has(&self, key: &str) -> bool {
        PROTO_KEYS.contains(&key) || key == "TZ" || self.vars.iter().any(|(k, _)| Env::same(k, key))
    }

    /// `process.env[key] = value`.
    pub fn set(&mut self, key: &str, value: &str) {
        match self.vars.iter_mut().find(|(k, _)| Env::same(k, key)) {
            Some(slot) => slot.1 = value.to_string(),
            None => self.vars.push((key.to_string(), value.to_string())),
        }
    }

    /// Every variable, as a child process started by the TypeScript gets them.
    pub fn vars(&self) -> impl Iterator<Item = (&str, &str)> {
        self.vars.iter().map(|(k, v)| (k.as_str(), v.as_str()))
    }

    /// `delete process.env[key]`.
    pub fn remove(&mut self, key: &str) {
        self.vars.retain(|(k, _)| !Env::same(k, key));
    }
}

/// Names every JavaScript object inherits. Looking one of them up in a parsed
/// JSON object finds the inherited member, not "missing".
const PROTO_KEYS: &[&str] = &[
    "__proto__", "constructor", "hasOwnProperty", "isPrototypeOf", "propertyIsEnumerable", "toLocaleString",
    "toString", "valueOf", "__defineGetter__", "__defineSetter__", "__lookupGetter__", "__lookupSetter__",
];

/// One profile of profiles.json, as far as reading a token needs it.
#[derive(Clone)]
pub struct Profile {
    pub token: String,
    pub cookie: Option<String>,
    identity: Option<String>,
    team_id: Option<Value>,
    /// ts/profiles.ts isReadonlyProfile: `readonly` present and not null or false.
    pub readonly: bool,
}

/// Where a token came from, by name: (name, from the environment, profiles it
/// won over, the profile's own name when it is one).
type TokenSource = (String, bool, bool, Option<String>);

/// profiles.json, as far as reading a token needs it.
#[derive(Default)]
struct Profiles {
    /// Profiles in the order `Object.keys` lists them.
    list: Vec<(String, Profile)>,
    /// `users`: identity → shared cookie.
    users: Map<String, Value>,
}

pub struct Config {
    /// `process.env` as the script starts: the environment, and what bun read
    /// from the working directory's .env files (before ts/cli.ts's own).
    pub start_env: Env,
    pub env: Env,
    pub cwd: PathBuf,
    /// `os.homedir()`.
    homedir: PathBuf,
    /// ts/cli.ts dotenvSource: which of its dotenv files set a key.
    dotenv_source: Vec<(String, String)>,
    /// ts/cli.ts globalDotenvValue: every value a global dotenv file holds.
    global_dotenv_values: Vec<(String, String, String)>,
    /// Where the working directory's .env files would send requests: kept
    /// apart, never in `env`.
    project: ProjectEnv,
    /// profiles.json, read when something first asks for a profile: a file
    /// that cannot be used stops only the commands that need it.
    profiles: OnceCell<Result<Profiles, String>>,
    warned: Cell<bool>,
    /// ts/profiles.ts tokenSource(): where resolveToken's last answer came from.
    token_source: RefCell<Option<TokenSource>>,
    /// ts/slack.ts authSourceLabel: set by the handler's `tok(argv)`.
    auth_source: RefCell<Option<String>>,
    token_note_shown: Cell<bool>,
    cookie_memo: RefCell<Option<Option<String>>>,
    /// A lockfile the cookie lookup could not read: the TypeScript reads it
    /// later, in the handler, so the command ends there (`prepare_cli_token`).
    unread_lockfile: RefCell<Option<String>>,
}

fn read_text(path: &Path) -> Option<String> {
    std::fs::read(path).ok().map(|b| String::from_utf8_lossy(&b).into_owned())
}

/// `readFileSync(path, "utf8")`, or the message node's error has.
fn read_or_message(path: &Path) -> Result<String, String> {
    std::fs::read(path).map(|b| String::from_utf8_lossy(&b).into_owned()).map_err(|e| read_error(path, &e))
}

/// The message of the error `readFileSync` throws for `e`.
pub fn read_error(path: &Path, e: &std::io::Error) -> String {
    if path.is_dir() {
        return "EISDIR: illegal operation on a directory, read".into();
    }
    match e.kind() {
        std::io::ErrorKind::PermissionDenied => format!("EACCES: permission denied, open '{}'", path.display()),
        std::io::ErrorKind::NotFound => format!("ENOENT: no such file or directory, open '{}'", path.display()),
        _ => format!("EIO: i/o error, read '{}'", path.display()),
    }
}

/// An error the TypeScript throws out of main(): its message, exit 1.
fn fatal(message: &str) -> ! {
    crate::out::err(message);
    crate::out::exit(1)
}

/// libuv's uv_os_homedir without HOME: the user's record in the system.
#[cfg(unix)]
fn system_home() -> Option<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    // SAFETY: getpwuid's record is read at once, before any other call
    // that could reuse it; this runs once, at start, on the main thread.
    unsafe {
        let pw = libc::getpwuid(libc::getuid());
        if pw.is_null() || (*pw).pw_dir.is_null() {
            return None;
        }
        let dir = std::ffi::CStr::from_ptr((*pw).pw_dir).to_bytes();
        (!dir.is_empty()).then(|| PathBuf::from(std::ffi::OsStr::from_bytes(dir)))
    }
}

#[cfg(not(unix))]
fn system_home() -> Option<PathBuf> {
    std::env::home_dir().filter(|h| !h.as_os_str().is_empty())
}

/// `existsSync`: follows symlinks; a broken one does not exist.
fn exists(path: &Path) -> bool {
    path.exists()
}

/// ts/profiles.ts readEnvFile: every read error is "no values"; a key seen
/// twice keeps its last value.
fn read_env_file(path: &Path) -> Vec<(String, String)> {
    if !exists(path) {
        return Vec::new();
    }
    let Some(text) = read_text(path) else { return Vec::new() };
    let mut out: Vec<(String, String)> = Vec::new();
    for raw in text.split('\n') {
        if let Some((k, v)) = env_line(raw) {
            match out.iter_mut().find(|(ok, _)| ok == k) {
                Some(e) => e.1 = v.to_string(),
                None => out.push((k.to_string(), v.to_string())),
            }
        }
    }
    out
}

fn first_value(vars: &[(String, String)], keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|key| vars.iter().find(|(k, v)| k == key && !v.is_empty()).map(|(_, v)| v.clone()))
}

/// Whether `path` is one of `paths`, however either is spelled.
fn same_path(paths: &[PathBuf], path: &Path) -> bool {
    let real = |p: &Path| std::fs::canonicalize(p).ok();
    paths.iter().any(|p| p == path || matches!((real(p), real(path)), (Some(a), Some(b)) if a == b))
}

/// ts/brand.ts preferExisting.
fn prefer_existing(path: PathBuf, legacy: PathBuf) -> PathBuf {
    if !exists(&path) && exists(&legacy) { legacy } else { path }
}

/// `String(path)` of a dotenv path as ts/cli.ts builds it.
fn path_text(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

impl Config {
    /// ts/cli.ts main() before yargs: the environment bun gives the script,
    /// then loadDotenvFiles.
    pub fn load() -> Config {
        let mut start_env = Env::from_process();
        // os.homedir(): HOME (USERPROFILE on Windows), else the system's
        // record of the user.
        let homedir = if cfg!(windows) { start_env.truthy("USERPROFILE") } else { start_env.truthy("HOME") }
            .map(PathBuf::from)
            .or_else(system_home)
            .unwrap_or_else(|| PathBuf::from("/"));
        let cwd = match std::env::current_dir() {
            Ok(cwd) => cwd,
            Err(e) => fatal(&format!("ENOENT: no such file or directory, uv_cwd ({e})")),
        };
        // ts/cli.ts loadDotenvFiles: the global files, then the project's; the
        // first value of a key wins, and the process's own value beats them all.
        let global = [homedir.join(".slack-cli").join(".env.local"), homedir.join(".config").join("slack-cli").join(".env")];
        let mut project = ProjectEnv::default();
        for v in dotenv::bun_env_by_file(&cwd, &start_env.vars) {
            let path = cwd.join(v.file);
            let own = same_path(&global, &path);
            if project_env::routes(&v.key) && !own {
                project.add(&path, &v.key, v.literal.then_some(&v.value));
            } else if project_env::programs(&v.key) && !own {
                project.add_program(&path, &v.key);
            } else if v.literal || own || !project_env::labels(&v.key) {
                start_env.vars.push((v.key, v.value));
            }
        }
        let mut env = Env { vars: start_env.vars.clone() };
        let dotenvs = [global[0].clone(), global[1].clone(), cwd.join(".slack-cli").join(".env.local"), cwd.join(".env.local"), cwd.join(".env")];
        let mut dotenv_source = Vec::new();
        let mut global_dotenv_values = Vec::new();
        for path in &dotenvs {
            if !exists(path) {
                continue;
            }
            let text = read_or_message(path).unwrap_or_else(|m| fatal(&m));
            for raw in text.split('\n') {
                if let Some((k, v)) = env_line(raw) {
                    if global.contains(path) {
                        global_dotenv_values.push((k.to_string(), path_text(path), v.to_string()));
                    }
                    if project_env::routes(k) && !same_path(&global, path) {
                        if !env.has(k) && !project.has(k) {
                            project.add(path, k, Some(v));
                        }
                    } else if project_env::programs(k) && !same_path(&global, path) {
                        if !env.has(k) && !project.has_program(k) {
                            project.add_program(path, k);
                        }
                    } else if !env.has(k) {
                        env.vars.push((k.to_string(), v.to_string()));
                        dotenv_source.push((k.to_string(), path_text(path)));
                    }
                }
            }
        }
        Config {
            start_env,
            env,
            cwd,
            homedir,
            dotenv_source,
            global_dotenv_values,
            project,
            profiles: OnceCell::new(),
            warned: Cell::new(false),
            token_source: RefCell::new(None),
            auth_source: RefCell::new(None),
            token_note_shown: Cell::new(false),
            cookie_memo: RefCell::new(None),
            unread_lockfile: RefCell::new(None),
        }
    }

    /// A configuration with exactly these environment variables and nothing
    /// on disk, for unit tests.
    #[cfg(test)]
    pub fn for_tests(vars: &[(&str, &str)]) -> Config {
        let vars: Vec<(String, String)> = vars.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        let nowhere = PathBuf::from("/nonexistent-slack-hub-test");
        Config {
            start_env: Env { vars: vars.clone() },
            env: Env { vars },
            cwd: nowhere.clone(),
            homedir: nowhere,
            dotenv_source: Vec::new(),
            global_dotenv_values: Vec::new(),
            project: ProjectEnv::default(),
            profiles: OnceCell::new(),
            warned: Cell::new(false),
            token_source: RefCell::new(None),
            auth_source: RefCell::new(None),
            token_note_shown: Cell::new(false),
            cookie_memo: RefCell::new(None),
            unread_lockfile: RefCell::new(None),
        }
    }

    /// `os.homedir()`.
    pub fn homedir(&self) -> &Path {
        &self.homedir
    }

    /// Where SLACK_BOT_TOKEN came from, as ts/cli.ts's middleware names it for
    /// botIntentRefusal: the dotenv file that set it, else a global dotenv
    /// file holding the same value, else "shell".
    pub fn bot_token_source(&self, bot: &str) -> String {
        self.dotenv_source
            .iter()
            .find(|(k, _)| k == "SLACK_BOT_TOKEN")
            .map(|(_, p)| p.clone())
            .or_else(|| self.global_dotenv_values.iter().find(|(k, _, v)| k == "SLACK_BOT_TOKEN" && v == bot).map(|(_, p, _)| p.clone()))
            .unwrap_or_else(|| "shell".into())
    }

    /// ts/cli.ts GLOBAL_DOTENVS.
    pub fn global_dotenvs(&self) -> [String; 2] {
        [path_text(&self.homedir.join(".slack-cli").join(".env.local")), path_text(&self.homedir.join(".config").join("slack-cli").join(".env"))]
    }

    /// `process.env.HOME || homedir()`.
    pub fn home(&self) -> PathBuf {
        self.env.truthy("HOME").map(PathBuf::from).unwrap_or_else(|| self.homedir.clone())
    }

    fn profiles_path(&self) -> PathBuf {
        self.home().join(".config").join("slack-cli").join("profiles.json")
    }

    fn local_lockfile(&self) -> PathBuf {
        self.cwd.join(".slack-cli").join("workspace")
    }

    fn global_lockfile(&self) -> PathBuf {
        self.home().join(".slack-cli").join("workspace")
    }

    /// The environment for a request to the Slack API that carries these
    /// credentials (ts/projectEnv.ts): `env`, and what a .env file of the
    /// working directory says about routes when it holds them all itself.
    pub fn api_env(&self, credentials: &[&str]) -> Env {
        self.project.env_for(&self.env, credentials, |k| k != "SLACK_RELAY_URL")
    }

    /// `api_env` for the relay, whose credential is its own token.
    pub fn relay_env(&self, token: &str) -> Env {
        self.project.env_for(&self.env, &[token], |k| k != "SLACK_API_BASE")
    }

    /// Before `ay` is started: says, once, that a name for it in a .env file of
    /// the working directory was left out.
    pub fn programs_ignored(&self) {
        self.project.programs_ignored();
    }

    /// The environment of a process this one starts: `process.env`, marked
    /// (update_check::mark_vars) with what in it is not the user's own.
    pub fn child_vars(&self) -> Vec<(OsString, OsString)> {
        let mut vars: Vec<(OsString, OsString)> = self.env.vars().filter(|(k, _)| *k != "UPDATES_ENV").map(|(k, v)| (k.into(), v.into())).collect();
        if let Some((name, value)) = crate::update_check::mark_vars(vars.iter().cloned()) {
            vars.push((name.into(), value.into()));
        }
        vars
    }

    /// profiles.json as ts/profiles.ts load() reads it, once; `Err` is the
    /// message it throws. A token is `String(token)`, a cookie or identity
    /// that is not a string is none.
    fn read_profiles(&self) -> Result<&Profiles, String> {
        self.profiles
            .get_or_init(|| {
                let path = self.profiles_path();
                if !exists(&path) {
                    return Ok(Profiles::default());
                }
                let store = crate::profiles_write::parse_store(&path, &read_or_message(&path)?)?;
                let string = |p: &Value, k: &str| match p.get(k) {
                    Some(Value::String(s)) => Some(s.clone()),
                    _ => None,
                };
                let mut out = Profiles::default();
                if let Some(Value::Object(m)) = store.get("profiles") {
                    for name in js::key_order(m) {
                        let p = &m[name.as_str()];
                        let token = match p.get("token") {
                            Some(Value::String(s)) => s.clone(),
                            Some(v) => js::to_string(Some(v)),
                            None => "undefined".into(),
                        };
                        let readonly = !matches!(p.get("readonly"), None | Some(Value::Null) | Some(Value::Bool(false)));
                        out.list.push((name.clone(), Profile { token, cookie: string(p, "cookie"), identity: string(p, "identity"), team_id: p.get("teamId").cloned(), readonly }));
                    }
                }
                if let Some(Value::Object(users)) = store.get("users") {
                    out.users = users.clone();
                    for v in out.users.values_mut() {
                        if let Value::Object(u) = v {
                            if !matches!(u.get("cookie"), None | Some(Value::String(_))) {
                                u.remove("cookie");
                            }
                        }
                    }
                }
                Ok(out)
            })
            .as_ref()
            .map_err(Clone::clone)
    }

    /// `load()` where its error ends the command.
    fn profiles(&self) -> &Profiles {
        self.read_profiles().unwrap_or_else(|m| fatal(&m))
    }

    /// `profiles[name]`. A name only an inherited member answers to (`constructor`)
    /// is no profile here.
    fn lookup(&self, name: &str) -> Option<&Profile> {
        self.profiles().list.iter().find(|(n, _)| n == name).map(|(_, p)| p)
    }

    fn names(&self) -> String {
        self.profiles().list.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>().join(", ")
    }

    /// ts/profiles.ts readLockfile. One that cannot be read (a directory)
    /// ends the command with readFileSync's message, as there.
    fn read_lockfile(&self, path: &Path) -> Option<String> {
        if !exists(path) {
            return None;
        }
        let text = read_or_message(path).unwrap_or_else(|m| fatal(&m));
        let t = js::trim(&text);
        (!t.is_empty()).then(|| t.to_string())
    }

    /// `read_lockfile` for the cookie lookup: an error is kept for later.
    fn read_lockfile_later(&self, path: &Path) -> Option<String> {
        if !exists(path) {
            return None;
        }
        let text = match read_or_message(path) {
            Ok(t) => t,
            Err(m) => {
                self.unread_lockfile.borrow_mut().get_or_insert(m);
                return None;
            }
        };
        let t = js::trim(&text);
        (!t.is_empty()).then(|| t.to_string())
    }

    /// ts/profiles.ts walkDirEnv: from `start` up to $HOME, then the global
    /// ~/.slack-hub/.env.local.
    fn walk_dir_env(&self, keys: &[&str]) -> Option<String> {
        let home = self.home();
        let mut dir = self.cwd.clone();
        loop {
            for f in [dir.join(".slack-hub").join(".env.local"), dir.join(".slack-term").join(".env.local"), dir.join(".env.local")] {
                if let Some(v) = first_value(&read_env_file(&f), keys) {
                    return Some(v);
                }
            }
            if dir.as_os_str() == home.as_os_str() {
                break;
            }
            match dir.parent() {
                Some(up) => dir = up.to_path_buf(),
                None => break,
            }
        }
        let global = prefer_existing(home.join(".slack-hub").join(".env.local"), home.join(".slack-term").join(".env.local"));
        first_value(&read_env_file(&global), keys)
    }

    /// ts/profiles.ts readonlyProfileFor: the read-only profile the token
    /// resolveToken would pick belongs to — the selected profile itself, or
    /// for a token from the environment a read-only profile holding that same
    /// token. Prints nothing; no token (or a profiles.json that cannot be
    /// read, which stops every command that needs a token) is `None`.
    pub fn readonly_profile_for(&self, workspace: Option<&str>) -> Option<String> {
        let token = self.resolve_token_with(workspace, true).ok()?;
        let own = self.token_source.borrow().as_ref().and_then(|s| s.3.clone());
        match own {
            Some(name) => self.lookup(&name).filter(|p| p.readonly).map(|_| name),
            None => self.profiles().list.iter().find(|(_, p)| p.readonly && p.token == token).map(|(n, _)| n.clone()),
        }
    }

    /// ts/profiles.ts resolveToken. `Err` is the error's message.
    pub fn resolve_token(&self, workspace: Option<&str>) -> Result<String, String> {
        self.resolve_token_with(workspace, false)
    }

    /// resolveToken(workspace, { quiet }): `quiet` leaves out the legacy-variable warning.
    fn resolve_token_with(&self, workspace: Option<&str>, quiet: bool) -> Result<String, String> {
        self.read_profiles()?;
        let not_found = |w: &str| format!("Workspace \"{w}\" not found. Available: {}", if self.profiles().list.is_empty() { "(none)".into() } else { self.names() });
        // srcd(): the answer, with where it came from.
        let src = |t: String, name: String, env: bool, shadowed: bool| -> String {
            *self.token_source.borrow_mut() = Some((name, env, shadowed, None));
            t
        };
        let profile_src = |t: String, name: String, profile: &str| -> String {
            *self.token_source.borrow_mut() = Some((name, false, false, Some(profile.to_string())));
            t
        };
        let has_profiles = !self.profiles().list.is_empty();
        if let Some(w) = workspace.filter(|w| !w.is_empty()) {
            // profiles["constructor"] is a function: its `token` is undefined,
            // which the middleware then calls startsWith on.
            if PROTO_KEYS.contains(&w) && self.profiles().list.iter().all(|(n, _)| n != w) {
                return Err("undefined is not an object (evaluating 'active.startsWith')".into());
            }
            return self.lookup(w).map(|p| profile_src(p.token.clone(), format!("profile \"{w}\" (--workspace)"), w)).ok_or_else(|| not_found(w));
        }
        if let Some(t) = self.env.truthy("SLACK_TOKEN") {
            return Ok(src(t.to_string(), "SLACK_TOKEN".into(), true, has_profiles));
        }
        let bot = self.env.get("SLACK_BOT_TOKEN");
        let legacy_xoxp = self.env.get("SLACK_MCP_XOXP_TOKEN");
        let legacy = bot.or(legacy_xoxp);
        if let Some(t) = legacy.filter(|t| !t.is_empty()) {
            if !has_profiles {
                let name = if bot.is_some_and(|b| !b.is_empty()) { "SLACK_BOT_TOKEN" } else { "SLACK_MCP_XOXP_TOKEN" };
                return Ok(src(t.to_string(), name.into(), true, false));
            }
        }
        let legacy_user = [bot, legacy_xoxp].into_iter().flatten().find(|t| !t.is_empty() && !t.starts_with("xoxb-"));
        if let Some(lu) = legacy_user {
            if has_profiles && !quiet {
                let env_file = self.walk_dir_env(&["SLACK_BOT_TOKEN", "SLACK_MCP_XOXP_TOKEN"]);
                if env_file.as_deref() != Some(lu) && !self.warned.replace(true) {
                    crate::out::err(
                        "Warning: SLACK_MCP_XOXP_TOKEN / SLACK_BOT_TOKEN is set but workspace profiles exist — using profiles.\n  Migrate to SLACK_TOKEN=... or remove from your shell config.",
                    );
                }
            }
        }
        if let Some(t) = self.walk_dir_env(&["SLACK_TOKEN"]) {
            return Ok(src(t, "SLACK_TOKEN (from an env file above the current directory)".into(), true, has_profiles));
        }
        if let Some(sel) = self.env.truthy("SLACK_WORKSPACE") {
            return self.lookup(sel).map(|p| profile_src(p.token.clone(), format!("profile \"{sel}\" (SLACK_WORKSPACE)"), sel)).ok_or_else(|| not_found(sel));
        }
        if let Some(local) = self.read_lockfile(&self.local_lockfile()) {
            return self
                .lookup(&local)
                .map(|p| profile_src(p.token.clone(), format!("profile \"{local}\" (.slack-cli/workspace)"), &local))
                .ok_or_else(|| format!("Workspace \"{local}\" (from .slack-cli/workspace) not found in profiles."));
        }
        if let Some(global) = self.read_lockfile(&self.global_lockfile()) {
            return self
                .lookup(&global)
                .map(|p| profile_src(p.token.clone(), format!("profile \"{global}\" (~/.slack-cli/workspace)"), &global))
                .ok_or_else(|| format!("Workspace \"{global}\" (from ~/.slack-cli/workspace) not found in profiles."));
        }
        if has_profiles {
            return Err(format!(
                "Workspace not selected ({} available).\n  Select locally:  slack auth use <name>          (writes .slack-cli/workspace)\n  Select globally: slack auth use -g <name>       (writes ~/.slack-cli/workspace)",
                self.names()
            ));
        }
        Err("No Slack token found.\n  Run one of:\n    slack auth login          — interactive wizard (desktop / browser / token / new app)\n    slack auth login chrome   — import workspaces from Chrome (all platforms)\n    slack auth cookie         — attach the xoxd cookie from Chrome (macOS/Windows)\n    slack auth firefox        — attach the xoxd cookie from Firefox (all platforms)\n    slack auth token --token xoxp-...   — paste an existing token\n  Or set SLACK_TOKEN=xoxp-... in .slack-hub/.env.local".into())
    }

    /// ts/cli.ts main()'s `tok(argv)`, which a handler calls for the user
    /// token: resolveToken again, then the source named (never the value)
    /// for an auth failure to point at (authSourceHint), and once per run a
    /// note when an environment token wins over profiles.json. An identity
    /// (`slack @who`) put the token there on purpose: it is named as such.
    pub fn prepare_cli_token(&self, workspace: Option<&str>) {
        if self.resolve_token(workspace).is_err() {
            return;
        }
        let Some((name, is_env, shadowed, _)) = self.token_source.borrow().clone() else { return };
        let identity = self.env.get("SLACK_HUB_IDENTITY").filter(|i| !i.is_empty());
        let file = is_env.then(|| self.dotenv_source.iter().find(|(k, _)| k == "SLACK_TOKEN").map(|(_, p)| p.as_str())).flatten();
        let label = match (identity.filter(|_| is_env), file) {
            (Some(who), _) => format!("identity @{who}"),
            (None, Some(file)) => format!("{name} in {file}"),
            (None, None) => name,
        };
        if identity.is_none() && is_env && shadowed && !self.token_note_shown.replace(true) {
            let cookie = if self.env.truthy("SLACK_COOKIE").is_some() { " (and SLACK_COOKIE)" } else { "" };
            crate::out::err(&format!("note: using {label}{cookie}, which overrides profiles.json ({}); unset it or pass --workspace <name> to use a profile", self.names()));
        }
        *self.auth_source.borrow_mut() = Some(label);
        if let Some(m) = self.unread_lockfile.borrow_mut().take() {
            fatal(&m);
        }
    }

    /// ts/slack.ts authSourceHint: after an auth failure, which credential
    /// it was, by name.
    pub fn auth_source_hint(&self, error: &str, token: &str) -> String {
        if !["invalid_auth", "not_authed", "token_revoked", "token_expired", "account_inactive"].contains(&error) { return String::new(); }
        if token.starts_with("xoxb-") {
            let source = self.env.truthy("SLACK_HUB_IDENTITY").map(|w| format!("identity @{w}")).unwrap_or_else(|| "SLACK_BOT_TOKEN".into());
            return format!(" (bot token from {source})");
        }
        self.auth_source.borrow().as_ref().map(|s| format!(" (token from {s})")).unwrap_or_default()
    }

    /// ts/profiles.ts resolveBotToken.
    pub fn resolve_bot_token(&self) -> Option<String> {
        self.env.get("SLACK_BOT_TOKEN").filter(|t| t.starts_with("xoxb-")).map(str::to_string)
    }

    /// ts/profiles.ts cookieFor: the profile's own cookie, else its identity's.
    fn cookie_for(&self, name: &str) -> Option<String> {
        if name.is_empty() {
            return None;
        }
        let (_, p) = self.profiles().list.iter().find(|(n, _)| n == name)?;
        if let Some(c) = p.cookie.as_ref().filter(|c| !c.is_empty()) {
            return Some(c.clone());
        }
        let identity = p.identity.as_ref().filter(|i| !i.is_empty())?;
        match self.profiles().users.get(identity.as_str()) {
            Some(Value::Object(u)) => u.get("cookie").and_then(Value::as_str).map(str::to_string),
            _ => None,
        }
    }

    /// ts/profiles.ts resolveCookie.
    pub fn resolve_cookie(&self, workspace: Option<&str>) -> Option<String> {
        if let Some(w) = workspace.filter(|w| !w.is_empty()) {
            return self.cookie_for(w);
        }
        if let Some(c) = self.env.truthy("SLACK_COOKIE") {
            return Some(c.to_string());
        }
        if let Some(c) = self.env.truthy("SLACK_MCP_XOXD_COOKIE") {
            return Some(c.to_string());
        }
        if self.env.truthy("SLACK_MCP_XOXP_TOKEN").is_some() && self.profiles().list.is_empty() {
            return self.env.get("SLACK_MCP_XOXD_COOKIE").map(str::to_string);
        }
        if let Some(c) = self.walk_dir_env(&["SLACK_COOKIE"]) {
            return Some(c);
        }
        if let Some(sel) = self.env.truthy("SLACK_WORKSPACE") {
            return self.cookie_for(sel);
        }
        if let Some(local) = self.read_lockfile_later(&self.local_lockfile()) {
            return self.cookie_for(&local);
        }
        if let Some(global) = self.read_lockfile_later(&self.global_lockfile()) {
            return self.cookie_for(&global);
        }
        None
    }

    /// `resolveCookie()` with no workspace, as the HTTP layer calls it for a
    /// session token that came without a cookie. Its inputs do not change
    /// during a run, so it is read once.
    pub fn default_cookie(&self) -> Option<String> {
        self.cookie_memo.borrow_mut().get_or_insert_with(|| self.resolve_cookie(None)).clone()
    }

    /// ts/cli.ts findUserTokenProfile: a user-token profile of the same team as
    /// the bot-token profile in use.
    pub fn user_token_profile(&self, current_token: &str) -> Option<(String, Profile)> {
        let listed: Vec<(String, Profile)> = self
            .profiles()
            .list
            .iter()
            .map(|(n, p)| {
                let mut p = p.clone();
                if let Some(c) = self.cookie_for(n).filter(|c| !c.is_empty()) {
                    p.cookie = Some(c);
                }
                (n.clone(), p)
            })
            .collect();
        let current = listed.iter().find(|(_, p)| p.token == current_token)?;
        listed
            .iter()
            .find(|(_, p)| (p.token.starts_with("xoxp-") || p.token.starts_with("xoxc-")) && js::strict_eq(p.team_id.as_ref(), current.1.team_id.as_ref()))
            .cloned()
    }

    /// ts/todo.ts isTestEnv: retries back off without sleeping under a test runner.
    pub fn test_env(&self) -> bool {
        self.env.truthy("VITEST").is_some() || self.env.get("NODE_ENV") == Some("test") || self.env.truthy("BUN_TEST").is_some()
    }
}
