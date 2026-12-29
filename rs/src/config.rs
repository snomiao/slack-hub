//! Where the TypeScript finds its configuration and credentials: the
//! environment after the dotenv files (ts/cli.ts loadDotenvFiles), profiles.json
//! and the workspace lockfiles (ts/profiles.ts), and the `.slack-hub/` scope
//! (ts/scope.ts).
//!
//! Some states make the JavaScript fail with its runtime's own words (a
//! profiles.json that is not JSON, a lockfile that is a directory) or depend on
//! what this port does not read (bunfig.toml, a .env form bun's parser has not
//! been shown to read like rs/src/dotenv.rs). For those, `Config::load`
//! returns `HandBack`: the invocation goes to the JavaScript, which is exact
//! by definition. settings.yml is rs/src/settings.rs's.

use crate::dotenv::{self, cli_line as env_line};
use crate::js;
use serde_json::{Map, Value};
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};

/// The invocation has to be answered by the JavaScript.
#[derive(Debug, PartialEq)]
pub struct HandBack;

/// `process.env`: the environment, then the dotenv files' values for keys it
/// did not have. A clone is `{ ...process.env }`.
#[derive(Clone)]
pub struct Env {
    vars: Vec<(String, String)>,
}

impl Env {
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

    /// `key in process.env`: inherited Object.prototype members count as present.
    fn has(&self, key: &str) -> bool {
        PROTO_KEYS.contains(&key) || self.vars.iter().any(|(k, _)| Env::same(k, key))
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

/// Proxy and certificate settings. bun's fetch and Rust's HTTP client do not
/// read them the same way (or at all, when only a dotenv file sets them).
const NET_VARS: &[&str] = &[
    "HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY", "NO_PROXY", "http_proxy", "https_proxy", "all_proxy", "no_proxy",
    "NODE_EXTRA_CA_CERTS", "NODE_TLS_REJECT_UNAUTHORIZED", "NODE_USE_SYSTEM_CA", "SSL_CERT_FILE", "SSL_CERT_DIR",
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
    /// Profiles in the order `Object.keys` lists them.
    profiles: Vec<(String, Profile)>,
    /// profiles.json's `users`: identity → shared cookie.
    users: Map<String, Value>,
    warned: Cell<bool>,
    /// ts/profiles.ts tokenSource(): where resolveToken's last answer came
    /// from, by name: (name, from the environment, profiles it won over, the
    /// profile's own name when it is one).
    token_source: RefCell<Option<(String, bool, bool, Option<String>)>>,
    /// ts/slack.ts authSourceLabel: set by the handler's `tok(argv)`.
    auth_source: RefCell<Option<String>>,
    token_note_shown: Cell<bool>,
    cookie_memo: RefCell<Option<Option<String>>>,
}

fn read_text(path: &Path) -> Result<String, HandBack> {
    std::fs::read(path).map(|b| String::from_utf8_lossy(&b).into_owned()).map_err(|_| HandBack)
}

/// `existsSync`: follows symlinks; a broken one does not exist.
fn exists(path: &Path) -> bool {
    path.exists()
}

/// `fs.readFileSync` would throw on this existing path (a directory, no access).
fn unreadable(path: &Path) -> bool {
    exists(path) && std::fs::File::open(path).and_then(|f| f.metadata()).map_or(true, |m| !m.is_file())
}

fn proto_key(name: &str) -> bool {
    PROTO_KEYS.contains(&name)
}

/// ts/profiles.ts readEnvFile: every read error is "no values"; a key seen
/// twice keeps its last value.
fn read_env_file(path: &Path) -> Vec<(String, String)> {
    if !exists(path) {
        return Vec::new();
    }
    let Ok(text) = read_text(path) else { return Vec::new() };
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

/// ts/brand.ts preferExisting.
fn prefer_existing(path: PathBuf, legacy: PathBuf) -> PathBuf {
    if !exists(&path) && exists(&legacy) { legacy } else { path }
}

/// `String(path)` of a dotenv path as ts/cli.ts builds it.
fn path_text(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

/// ts/cli.ts markEnv(), for the slack that is started with `env`: which of its
/// variables are not the user's own, for its update check. Those from `loaded`
/// on came from dotenv files; what this process was started with is
/// update_check.rs's to say.
fn mark_loaded(env: &mut Env, loaded: usize) {
    let mut words: Vec<String> = crate::update_check::mark().map(|(_, words)| words).into_iter().collect();
    words.extend(env.vars[loaded..].iter().filter(|(k, _)| !k.contains(char::is_whitespace)).map(|(k, _)| format!("-{k}")));
    if words.is_empty() {
        env.remove("UPDATES_ENV");
    } else {
        env.set("UPDATES_ENV", &words.join(" "));
    }
}

impl Config {
    /// `load`, then `check_workspace`.
    #[allow(dead_code)] // For handlers on their way to main.rs' NATIVE table.
    pub fn load_for(workspace: Option<&str>) -> Result<Config, HandBack> {
        let cfg = Config::load()?;
        cfg.check_workspace(workspace)?;
        Ok(cfg)
    }

    /// For commands that name a workspace without the middleware resolving it
    /// (auth, relay): a `-w` the profile lookup cannot answer as the
    /// JavaScript does is handed back.
    pub fn check_workspace(&self, workspace: Option<&str>) -> Result<(), HandBack> {
        if let Some(w) = workspace {
            self.lookup(w)?;
        }
        Ok(())
    }

    /// ts/cli.ts main() before yargs: the environment bun gives the script,
    /// then loadDotenvFiles. `HandBack` for what only the JavaScript can answer.
    pub fn load() -> Result<Config, HandBack> {
        let mut start_env = Env::from_process();
        // Options bun reads before the script: they can change what runs.
        if start_env.get("BUN_OPTIONS").is_some() {
            return Err(HandBack);
        }
        let homedir = if cfg!(windows) { start_env.truthy("USERPROFILE") } else { start_env.truthy("HOME") }.map(PathBuf::from).ok_or(HandBack)?;
        let cwd = std::env::current_dir().map_err(|_| HandBack)?;
        if exists(&cwd.join("bunfig.toml")) {
            return Err(HandBack);
        }
        let from_bun = {
            let shell = &start_env;
            dotenv::bun_env(&cwd, &|k| shell.get(k).map(str::to_string))?
        };
        let given = start_env.vars.len();
        start_env.vars.extend(from_bun);
        let mut env = Env { vars: start_env.vars.clone() };
        // ts/cli.ts loadDotenvFiles: the global files, then the project's; the
        // first value of a key wins, and the process's own value beats them all.
        let global = [homedir.join(".slack-cli").join(".env.local"), homedir.join(".config").join("slack-cli").join(".env")];
        let dotenvs = [global[0].clone(), global[1].clone(), cwd.join(".slack-cli").join(".env.local"), cwd.join(".env.local"), cwd.join(".env")];
        let mut dotenv_source = Vec::new();
        let mut global_dotenv_values = Vec::new();
        for path in &dotenvs {
            if !exists(path) {
                continue;
            }
            let text = read_text(path)?;
            for raw in text.split('\n') {
                if let Some((k, v)) = env_line(raw) {
                    if global.contains(path) {
                        global_dotenv_values.push((k.to_string(), path_text(path), v.to_string()));
                    }
                    if !env.has(k) {
                        env.vars.push((k.to_string(), v.to_string()));
                        dotenv_source.push((k.to_string(), path_text(path)));
                    }
                }
            }
        }
        mark_loaded(&mut env, given);
        if NET_VARS.iter().any(|k| env.get(k).is_some()) {
            return Err(HandBack);
        }
        // Where ICU takes its time zone data from (bun's own ICU and Apple's
        // alike), in place of the data rs/src/tz.rs was compared with.
        if env.get("ICU_TIMEZONE_FILES_DIR").is_some() {
            return Err(HandBack);
        }
        let mut cfg = Config {
            start_env,
            env,
            cwd,
            homedir,
            dotenv_source,
            global_dotenv_values,
            profiles: Vec::new(),
            users: Map::new(),
            warned: Cell::new(false),
            token_source: RefCell::new(None),
            auth_source: RefCell::new(None),
            token_note_shown: Cell::new(false),
            cookie_memo: RefCell::new(None),
        };
        cfg.load_profiles()?;
        for lock in [cfg.local_lockfile(), cfg.global_lockfile()] {
            if unreadable(&lock) {
                return Err(HandBack);
            }
        }
        let cache = cfg.home().join(".config").join("slack-cli").join("cache.json");
        if exists(&cache) {
            if let Ok(text) = read_text(&cache) {
                serde_json::from_str::<Value>(&text).map_err(|_| HandBack)?;
            }
        }
        Ok(cfg)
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
            profiles: Vec::new(),
            users: Map::new(),
            warned: Cell::new(false),
            token_source: RefCell::new(None),
            auth_source: RefCell::new(None),
            token_note_shown: Cell::new(false),
            cookie_memo: RefCell::new(None),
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

    /// profiles.json, accepted only in the shape the TypeScript reads without
    /// tripping over it.
    fn load_profiles(&mut self) -> Result<(), HandBack> {
        let path = self.profiles_path();
        if !exists(&path) {
            return Ok(());
        }
        let text = read_text(&path)?;
        let store: Value = serde_json::from_str(&text).map_err(|_| HandBack)?;
        let Value::Object(top) = store else { return Err(HandBack) };
        let Some(Value::Object(profiles)) = top.get("profiles") else { return Err(HandBack) };
        for name in js::key_order(profiles) {
            let Value::Object(p) = &profiles[name.as_str()] else { return Err(HandBack) };
            let Some(Value::String(token)) = p.get("token") else { return Err(HandBack) };
            let string_or_absent = |k: &str| -> Result<Option<String>, HandBack> {
                match p.get(k) {
                    None => Ok(None),
                    Some(Value::String(s)) => Ok(Some(s.clone())),
                    Some(_) => Err(HandBack),
                }
            };
            let profile = Profile {
                token: token.clone(),
                cookie: string_or_absent("cookie")?,
                identity: string_or_absent("identity")?,
                team_id: p.get("teamId").cloned(),
                readonly: !matches!(p.get("readonly"), None | Some(Value::Null) | Some(Value::Bool(false))),
            };
            self.profiles.push((name.clone(), profile));
        }
        match top.get("users") {
            None | Some(Value::Null) => {}
            Some(Value::Object(users)) => {
                for v in users.values() {
                    if let Value::Object(u) = v {
                        if !matches!(u.get("cookie"), None | Some(Value::String(_))) {
                            return Err(HandBack);
                        }
                    }
                }
                self.users = users.clone();
            }
            Some(_) => return Err(HandBack),
        }
        Ok(())
    }

    /// `profiles[name]`. A name that only an inherited member answers to would
    /// make the TypeScript use `undefined` as the token.
    fn lookup(&self, name: &str) -> Result<Option<&Profile>, HandBack> {
        match self.profiles.iter().find(|(n, _)| n == name) {
            Some((_, p)) => Ok(Some(p)),
            None if proto_key(name) => Err(HandBack),
            None => Ok(None),
        }
    }

    fn names(&self) -> String {
        self.profiles.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>().join(", ")
    }

    /// ts/profiles.ts readLockfile.
    fn read_lockfile(&self, path: &Path) -> Option<String> {
        if !exists(path) {
            return None;
        }
        let text = read_text(path).ok()?;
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
    /// token. Prints nothing; no token is `None`.
    pub fn readonly_profile_for(&self, workspace: Option<&str>) -> Result<Option<String>, HandBack> {
        let Ok(token) = self.resolve_token_with(workspace, true)? else { return Ok(None) };
        let own = self.token_source.borrow().as_ref().and_then(|s| s.3.clone());
        Ok(match own {
            Some(name) => self.lookup(&name)?.filter(|p| p.readonly).map(|_| name),
            None => self.profiles.iter().find(|(_, p)| p.readonly && p.token == token).map(|(n, _)| n.clone()),
        })
    }

    /// ts/profiles.ts resolveToken. `Err` is the error's message.
    pub fn resolve_token(&self, workspace: Option<&str>) -> Result<Result<String, String>, HandBack> {
        self.resolve_token_with(workspace, false)
    }

    /// resolveToken(workspace, { quiet }): `quiet` leaves out the legacy-variable warning.
    fn resolve_token_with(&self, workspace: Option<&str>, quiet: bool) -> Result<Result<String, String>, HandBack> {
        let not_found = |w: &str| format!("Workspace \"{w}\" not found. Available: {}", if self.profiles.is_empty() { "(none)".into() } else { self.names() });
        // srcd(): the answer, with where it came from.
        let src = |t: String, name: String, env: bool, shadowed: bool| -> String {
            *self.token_source.borrow_mut() = Some((name, env, shadowed, None));
            t
        };
        let profile_src = |t: String, name: String, profile: &str| -> String {
            *self.token_source.borrow_mut() = Some((name, false, false, Some(profile.to_string())));
            t
        };
        let has_profiles = !self.profiles.is_empty();
        if let Some(w) = workspace.filter(|w| !w.is_empty()) {
            return Ok(self.lookup(w)?.map(|p| profile_src(p.token.clone(), format!("profile \"{w}\" (--workspace)"), w)).ok_or_else(|| not_found(w)));
        }
        if let Some(t) = self.env.truthy("SLACK_TOKEN") {
            return Ok(Ok(src(t.to_string(), "SLACK_TOKEN".into(), true, has_profiles)));
        }
        let bot = self.env.get("SLACK_BOT_TOKEN");
        let legacy_xoxp = self.env.get("SLACK_MCP_XOXP_TOKEN");
        let legacy = bot.or(legacy_xoxp);
        if let Some(t) = legacy.filter(|t| !t.is_empty()) {
            if !has_profiles {
                let name = if bot.is_some_and(|b| !b.is_empty()) { "SLACK_BOT_TOKEN" } else { "SLACK_MCP_XOXP_TOKEN" };
                return Ok(Ok(src(t.to_string(), name.into(), true, false)));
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
            return Ok(Ok(src(t, "SLACK_TOKEN (from an env file above the current directory)".into(), true, has_profiles)));
        }
        if let Some(sel) = self.env.truthy("SLACK_WORKSPACE") {
            return Ok(self.lookup(sel)?.map(|p| profile_src(p.token.clone(), format!("profile \"{sel}\" (SLACK_WORKSPACE)"), sel)).ok_or_else(|| not_found(sel)));
        }
        if let Some(local) = self.read_lockfile(&self.local_lockfile()) {
            return Ok(self
                .lookup(&local)?
                .map(|p| profile_src(p.token.clone(), format!("profile \"{local}\" (.slack-cli/workspace)"), &local))
                .ok_or_else(|| format!("Workspace \"{local}\" (from .slack-cli/workspace) not found in profiles.")));
        }
        if let Some(global) = self.read_lockfile(&self.global_lockfile()) {
            return Ok(self
                .lookup(&global)?
                .map(|p| profile_src(p.token.clone(), format!("profile \"{global}\" (~/.slack-cli/workspace)"), &global))
                .ok_or_else(|| format!("Workspace \"{global}\" (from ~/.slack-cli/workspace) not found in profiles.")));
        }
        if has_profiles {
            return Ok(Err(format!(
                "Workspace not selected ({} available).\n  Select locally:  slack auth use <name>          (writes .slack-cli/workspace)\n  Select globally: slack auth use -g <name>       (writes ~/.slack-cli/workspace)",
                self.names()
            )));
        }
        Ok(Err("No Slack token found.\n  Run one of:\n    slack auth login          — interactive wizard (desktop / browser / token / new app)\n    slack auth login chrome   — import workspaces from Chrome (all platforms)\n    slack auth cookie         — attach the xoxd cookie from Chrome (macOS/Windows)\n    slack auth firefox        — attach the xoxd cookie from Firefox (all platforms)\n    slack auth token --token xoxp-...   — paste an existing token\n  Or set SLACK_TOKEN=xoxp-... in .slack-hub/.env.local".into()))
    }

    /// ts/cli.ts main()'s `tok(argv)`, which a handler calls for the user
    /// token: resolveToken again, then the source named (never the value)
    /// for an auth failure to point at (authSourceHint), and once per run a
    /// note when an environment token wins over profiles.json. An identity
    /// (`slack @who`) put the token there on purpose: it is named as such.
    pub fn prepare_cli_token(&self, workspace: Option<&str>) {
        if !matches!(self.resolve_token(workspace), Ok(Ok(_))) {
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
        let (_, p) = self.profiles.iter().find(|(n, _)| n == name)?;
        if let Some(c) = p.cookie.as_ref().filter(|c| !c.is_empty()) {
            return Some(c.clone());
        }
        let identity = p.identity.as_ref().filter(|i| !i.is_empty())?;
        match self.users.get(identity.as_str()) {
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
        if self.env.truthy("SLACK_MCP_XOXP_TOKEN").is_some() && self.profiles.is_empty() {
            return self.env.get("SLACK_MCP_XOXD_COOKIE").map(str::to_string);
        }
        if let Some(c) = self.walk_dir_env(&["SLACK_COOKIE"]) {
            return Some(c);
        }
        if let Some(sel) = self.env.truthy("SLACK_WORKSPACE") {
            return self.cookie_for(sel);
        }
        if let Some(local) = self.read_lockfile(&self.local_lockfile()) {
            return self.cookie_for(&local);
        }
        if let Some(global) = self.read_lockfile(&self.global_lockfile()) {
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
            .profiles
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
