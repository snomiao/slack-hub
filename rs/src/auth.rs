//! `slack auth …` and `slack login`, where they need no prompt: ts/cli.ts's
//! `auth` group (8483-8653) and hidden `login` (8891), ts/auth.ts saveToken,
//! cmdAuthToken, cmdAuthTokens, cmdAuthSave and cmdAuthLogin's token paths,
//! writing through profiles_write.rs.
//!
//! main.rs dispatches each subcommand here with the argv yargs.rs reads
//! (help and usage errors are yargs.rs'). What prompts or reads the Slack
//! app's or a browser's files is rs/src/auth_import.rs': the wizards (stdin
//! is a terminal), `auth app`, the desktop and browser imports, `auth cookie`
//! and `auth firefox`. An option given twice goes to the JavaScript.
//!
//! A piped token is read before it is known whether the answer can be given
//! here: auth.test may get no answer, or one that is not JSON, which the
//! JavaScript reports in its runtime's words. A hand-back after reading
//! stdin gives the JavaScript the same stdin again (`give_back_stdin`).

use crate::api::{Api, Fail};
use crate::cli;
use crate::config::{Config, HandBack};
use crate::profiles_write::{self as pw, Listed, Store};
use crate::middleware::Ready;
use crate::yargs::{self, Argv};
use crate::{auth_import, js, js_fallback, out};
use serde_json::{Map, Value};
use std::cell::RefCell;
use std::io::{IsTerminal, Read};
use std::path::{Path, PathBuf};

// ─────────────────────────────── arguments ───────────────────────────────

/// A string option as the commands here take it: absent, or one string
/// (`--token` with no value is `""`, the token read from stdin). Given twice
/// (an array), it goes to the JavaScript.
pub(crate) fn string(argv: &Argv, key: &str) -> Result<Option<String>, HandBack> {
    match argv.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err(HandBack),
    }
}

/// A boolean option (they all have a default here).
pub(crate) fn flag(argv: &Argv, key: &str) -> Result<bool, HandBack> {
    argv.get(key).and_then(Value::as_bool).ok_or(HandBack)
}

/// `-w`/`--workspace`, the only option of `auth env`, `ls`, `tokens`
/// (which declares its own, the same) and of bare `auth`.
struct WorkspaceOpts {
    workspace: Option<String>,
}

fn workspace_opts(argv: &Argv) -> Result<WorkspaceOpts, HandBack> {
    Ok(WorkspaceOpts { workspace: string(argv, "workspace")? })
}

/// `auth token [--token t] [--name n]`. `token` is `Some("")` for the empty one.
struct TokenOpts {
    token: Option<String>,
    name: Option<String>,
    workspace: Option<String>,
}

fn token_opts(argv: &Argv) -> Result<TokenOpts, HandBack> {
    Ok(TokenOpts { token: string(argv, "token")?, name: string(argv, "name")?, workspace: string(argv, "workspace")? })
}

/// `login` and `auth login` (its `$0`): the token and the import sources.
pub(crate) struct LoginOpts {
    token: Option<String>,
    name: Option<String>,
    pub(crate) yes: bool,
    pub(crate) from_desktop: bool,
    pub(crate) from_chrome: bool,
    pub(crate) from_firefox: bool,
    pub(crate) from_all: bool,
    workspace: Option<String>,
}

fn login_opts(argv: &Argv) -> Result<LoginOpts, HandBack> {
    Ok(LoginOpts {
        token: string(argv, "token")?,
        name: string(argv, "name")?,
        yes: flag(argv, "yes")?,
        from_desktop: flag(argv, "from-desktop")?,
        from_chrome: flag(argv, "from-chrome")?,
        from_firefox: flag(argv, "from-firefox")?,
        from_all: flag(argv, "from-all")?,
        workspace: string(argv, "workspace")?,
    })
}

/// `auth save --envfile f [-w name]` (yargs demands --envfile).
struct SaveOpts {
    envfile: String,
    workspace: Option<String>,
}

fn save_opts(argv: &Argv) -> Result<SaveOpts, HandBack> {
    Ok(SaveOpts { envfile: string(argv, "envfile")?.ok_or(HandBack)?, workspace: string(argv, "workspace")? })
}

/// `auth use <name> [-g]` and `auth logout <name>` (`-g` is `use`'s only).
struct NameOpts {
    name: String,
    global: bool,
    workspace: Option<String>,
}

/// `auth readonly <name> [--off]`.
struct ReadonlyOpts {
    name: String,
    off: bool,
    workspace: Option<String>,
}

fn readonly_opts(argv: &Argv) -> Result<ReadonlyOpts, HandBack> {
    Ok(ReadonlyOpts { name: string(argv, "name")?.ok_or(HandBack)?, off: flag(argv, "off")?, workspace: string(argv, "workspace")? })
}

fn name_opts(argv: &Argv) -> Result<NameOpts, HandBack> {
    Ok(NameOpts {
        name: string(argv, "name")?.ok_or(HandBack)?,
        global: argv.has("g") && flag(argv, "g")?,
        workspace: string(argv, "workspace")?,
    })
}

// ─────────────────────────────── handlers ───────────────────────────────
//
// main.rs' NATIVE table lists these under their yargs level keys. None needs
// a token from the middleware: `auth` and `login` are commands it lets through.

/// Bare `slack auth` (its hidden `$0`).
pub fn help(ready: &Ready, argv: &Argv) -> ! {
    serve(|| cmd_help(&ready.cfg, workspace_opts(argv)?))
}

pub fn token(ready: &Ready, argv: &Argv) -> ! {
    serve(|| cmd_token(&ready.cfg, token_opts(argv)?))
}

pub fn env(ready: &Ready, argv: &Argv) -> ! {
    serve(|| cmd_env(&ready.cfg, workspace_opts(argv)?))
}

pub fn tokens(ready: &Ready, argv: &Argv) -> ! {
    serve(|| cmd_tokens(&ready.cfg, workspace_opts(argv)?))
}

pub fn save(ready: &Ready, argv: &Argv) -> ! {
    serve(|| cmd_save(&ready.cfg, save_opts(argv)?))
}

/// `auth ls` (`list`, `status`).
pub fn ls(ready: &Ready, argv: &Argv) -> ! {
    serve(|| cmd_ls(&ready.cfg, workspace_opts(argv)?))
}

pub fn use_(ready: &Ready, argv: &Argv) -> ! {
    serve(|| cmd_use(&ready.cfg, name_opts(argv)?))
}

/// `auth readonly <name> [--off]`.
pub fn readonly(ready: &Ready, argv: &Argv) -> ! {
    serve(|| cmd_readonly(&ready.cfg, readonly_opts(argv)?))
}

/// `auth logout` (`rm`, `remove`).
pub fn logout(ready: &Ready, argv: &Argv) -> ! {
    serve(|| cmd_logout(&ready.cfg, name_opts(argv)?))
}

/// `auth login` with no source named (its `$0`), and the hidden `login`.
pub fn login(ready: &Ready, argv: &Argv) -> ! {
    serve(|| cmd_login(&ready.cfg, login_opts(argv)?))
}

/// Runs a command that prints as it goes and returns its exit code, or hands
/// the invocation back: when it says so, or panics before its first write.
pub(crate) fn serve(command: impl FnOnce() -> Result<i32, HandBack>) -> ! {
    match js_fallback::attempt(|| command().map_err(|HandBack| js_fallback::HandBack)) {
        Some(code) => out::exit(code),
        None => {
            give_back_stdin();
            out::hand_back()
        }
    }
}

/// An error thrown in a handler: its message, exit 1.
fn fail(message: &str) -> ! {
    cli::fail(message)
}

/// ts/profiles.ts resolveToken, thrown as the handler's error.
fn resolve_token(cfg: &Config, workspace: Option<&str>) -> Result<String, HandBack> {
    Ok(cfg.resolve_token(workspace)?.unwrap_or_else(|message| fail(&message)))
}

/// The workspace the lockfiles select: the local one, else the global one.
fn current(cfg: &Config) -> Option<String> {
    pw::read_lockfile(&local_lockfile(cfg)).or_else(|| pw::read_lockfile(&global_lockfile(cfg)))
}

fn local_lockfile(cfg: &Config) -> PathBuf {
    cfg.cwd.join(".slack-cli").join("workspace")
}

fn global_lockfile(cfg: &Config) -> PathBuf {
    cfg.home().join(".slack-cli").join("workspace")
}

pub(crate) fn listed(cfg: &Config) -> Result<Vec<Listed>, HandBack> {
    Ok(Store::load(&cfg.home())?.list(current(cfg).as_deref()))
}

/// `${value}` of a profile's field.
pub(crate) fn field(profile: &Map<String, Value>, key: &str) -> String {
    js::to_string(profile.get(key))
}

// ─────────────────────────────── commands ───────────────────────────────

/// Bare `slack auth`: its `$0` command's `y.showHelp(); process.exit(0)`,
/// the group's help on stderr, as yargs.rs answers `slack auth --help`: when
/// yargs would print it in English at 80 columns.
fn cmd_help(cfg: &Config, o: WorkspaceOpts) -> Result<i32, HandBack> {
    cfg.check_workspace(o.workspace.as_deref())?;
    if !yargs::text_as_generated(|k| cfg.env.get(k).map(str::to_string)) {
        return Err(HandBack);
    }
    out::err(yargs::help_text(&["auth".to_string()]).ok_or(HandBack)?);
    Ok(0)
}

/// `auth token`: the active token, or with `--token` the token saved.
fn cmd_token(cfg: &Config, o: TokenOpts) -> Result<i32, HandBack> {
    cfg.check_workspace(o.workspace.as_deref())?;
    match o.token.as_deref() {
        None => {
            let t = resolve_token(cfg, o.workspace.as_deref())?;
            out::out(&t);
            Ok(0)
        }
        // ts/auth.ts cmdAuthToken.
        Some(t) if !t.is_empty() => save_token(cfg, t, o.name.as_deref()),
        Some(_) => match piped_token()? {
            Some(t) => save_token(cfg, &t, o.name.as_deref()),
            None => auth_import::token_wizard(cfg),
        },
    }
}

/// The token piped to stdin, trimmed; `None` on a terminal (the wizard's).
fn piped_token() -> Result<Option<String>, HandBack> {
    if std::io::stdin().is_terminal() {
        return Ok(None);
    }
    let text = read_stdin()?;
    let t = js::trim(&text);
    if t.is_empty() {
        fail("No token provided on stdin.");
    }
    Ok(Some(t.to_string()))
}

/// ts/auth.ts saveToken without a readline: verify with auth.test, then
/// add the profile to profiles.json under `--name` or the team's slug.
fn save_token(cfg: &Config, token: &str, name_override: Option<&str>) -> Result<i32, HandBack> {
    // `Authorization: Bearer <token>`: bun's fetch trims a header value and
    // refuses some characters; only plain visible ASCII is sent as typed.
    if !token.bytes().all(|b| (0x21..=0x7e).contains(&b)) {
        return Err(HandBack);
    }
    out::err("Verifying token...");
    let api = Api::new(cfg).map_err(|_| HandBack)?;
    let resp = match api.get(token, "auth.test", &[], None) {
        Ok(r) => r,
        Err(Fail::HandBack) => return Err(HandBack),
        Err(e) => fail(&e.message()),
    };
    // ts/slack.ts authTest: each field `?? ""`.
    let get = |k: &str| js::coalesce(js::get(Some(&resp), k), None).cloned().unwrap_or_else(|| Value::String(String::new()));
    let team = get("team");
    // slugify calls team.toLowerCase(): anything but a string throws a TypeError.
    let Value::String(team_name) = &team else { return Err(HandBack) };
    let name = match name_override {
        Some(n) if !n.is_empty() => n.to_string(),
        _ => slugify(team_name),
    };
    let user = get("user");
    let mut profile = Map::new();
    profile.insert("token".into(), Value::String(token.to_string()));
    profile.insert("team".into(), team.clone());
    profile.insert("teamId".into(), get("team_id"));
    profile.insert("url".into(), get("url"));
    profile.insert("user".into(), user.clone());
    profile.insert("userId".into(), get("user_id"));
    let mut store = Store::load(&cfg.home())?;
    store.add(&name, profile)?;
    store.save()?;
    out::out(&format!("Saved workspace \"{name}\" to profiles.json: {team_name} ({})", js::to_string(Some(&user))));
    if cfg.env.truthy("SLACK_MCP_XOXP_TOKEN").is_some() {
        out::out("");
        out::out("Warning: SLACK_MCP_XOXP_TOKEN is set — it conflicts with profiles.");
        out::out("  Unset it: unset SLACK_MCP_XOXP_TOKEN  (and remove from ~/.zshrc / ~/.bashrc)");
    } else {
        out::out(&format!("  Run: slack auth use -g {name}"));
    }
    Ok(0)
}

/// ts/auth.ts slugify: `s.toLowerCase().replace(/[^a-z0-9]+/g, "-")
/// .replace(/^-|-$/g, "")`.
pub(crate) fn slugify(s: &str) -> String {
    let mut out = String::new();
    for c in s.to_lowercase().chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            out.push(c);
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    let out = out.strip_prefix('-').unwrap_or(&out);
    out.strip_suffix('-').unwrap_or(out).to_string()
}

/// `auth env`: the active credentials as single-quoted dotenv lines.
fn cmd_env(cfg: &Config, o: WorkspaceOpts) -> Result<i32, HandBack> {
    let ws = o.workspace.as_deref();
    cfg.check_workspace(ws)?;
    let token = resolve_token(cfg, ws)?;
    let cookie = if token.starts_with("xoxc-") { cfg.resolve_cookie(ws) } else { None };
    let mut entries = vec![("SLACK_TOKEN", token)];
    if let Some(c) = cookie.filter(|c| !c.is_empty()) {
        entries.push(("SLACK_COOKIE", c));
    }
    let mut lines = Vec::new();
    for (key, value) in entries {
        if value.contains(['\r', '\n', '\0', '\'']) {
            fail(&format!("Cannot export {key}: unsupported characters in credential"));
        }
        lines.push(format!("{key}='{value}'"));
    }
    out::out(&lines.join("\n"));
    Ok(0)
}

/// `auth tokens`: ts/auth.ts cmdAuthTokens.
fn cmd_tokens(cfg: &Config, o: WorkspaceOpts) -> Result<i32, HandBack> {
    let ws = o.workspace.as_deref();
    cfg.check_workspace(ws)?;
    let format = |name: &str, value: &str| -> String {
        if value.contains(['\r', '\n']) {
            fail(&format!("Invalid newline in {name}."));
        }
        let plain = !value.is_empty() && value.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'=' | b'-'));
        if plain { format!("{name}={value}") } else { format!("{name}={}", js::stringify_pretty(&Value::String(value.to_string()))) }
    };
    let mut lines = vec![format("SLACK_TOKEN", &resolve_token(cfg, ws)?)];
    if let Some(c) = cfg.resolve_cookie(ws).filter(|c| !c.is_empty()) {
        lines.push(format("SLACK_COOKIE", &c));
    }
    if ws.is_none() {
        if let Some(bot) = cfg.env.get("SLACK_BOT_TOKEN").filter(|t| t.starts_with("xoxb-")) {
            lines.push(format("SLACK_BOT_TOKEN", bot));
        }
    }
    out::out(&lines.join("\n"));
    Ok(0)
}

/// `auth ls` (`list`, `status`).
fn cmd_ls(cfg: &Config, o: WorkspaceOpts) -> Result<i32, HandBack> {
    cfg.check_workspace(o.workspace.as_deref())?;
    let profiles = listed(cfg)?;
    if profiles.is_empty() {
        out::out("No workspaces configured. Run: slack auth login");
        return Ok(0);
    }
    for Listed { name, profile, current } in &profiles {
        let url = js::coalesce(profile.get("url"), None).map(|u| js::to_string(Some(u))).unwrap_or_default();
        let user = if js::truthy(profile.get("user")) { format!("  ({})", field(profile, "user")) } else { String::new() };
        let readonly = if pw::is_readonly(profile) { "  [read-only]" } else { "" };
        out::out(&format!("{}{name}  {}{user}  {url}{readonly}", if *current { "* " } else { "  " }, field(profile, "team")));
    }
    Ok(0)
}

/// `auth save --envfile f`: ts/auth.ts cmdAuthSave.
fn cmd_save(cfg: &Config, o: SaveOpts) -> Result<i32, HandBack> {
    let ws = o.workspace.as_deref();
    cfg.check_workspace(ws)?;
    let profiles = listed(cfg)?;
    let selected = match ws {
        Some(w) => profiles.iter().find(|p| p.name == w),
        None => profiles.iter().find(|p| p.current).or(if profiles.len() == 1 { profiles.first() } else { None }),
    };
    let Some(selected) = selected else {
        fail(&match ws {
            Some(w) => format!("Workspace \"{w}\" not found. Run: slack auth ls"),
            None => "Select a workspace with slack auth use <name>, or pass --workspace <name>.".into(),
        })
    };
    let name = &selected.name;
    let cookie = match selected.profile.get("cookie") {
        Some(Value::String(c)) if !c.is_empty() => c.clone(),
        _ => fail(&format!("Workspace \"{name}\" has no session cookie. Run: slack auth chrome -w {name} or slack auth firefox -w {name}")),
    };
    let Some(Value::String(token)) = selected.profile.get("token") else { return Err(HandBack) };
    let path = pw::resolve(&cfg.cwd, &o.envfile).ok_or(HandBack)?;
    pw::save_to_env_file(Path::new(&path), &[("SLACK_TOKEN", token.as_str()), ("SLACK_COOKIE", cookie.as_str())])?;
    out::out(&format!("Saved token and cookie for workspace \"{name}\" to {path}"));
    Ok(0)
}

/// `auth use <name> [-g]`: the `.slack-cli/` of the working directory is
/// made first, also when the name turns out not to be a profile.
fn cmd_use(cfg: &Config, o: NameOpts) -> Result<i32, HandBack> {
    cfg.check_workspace(o.workspace.as_deref())?;
    let store = Store::load(&cfg.home())?;
    let known = store.has(&o.name)?;
    if !o.global {
        pw::ensure_slack_cli_dir(&cfg.cwd.join(".slack-cli"))?;
    }
    if !known {
        fail(&format!("Profile not found: {}", o.name));
    }
    let lockfile = if o.global { global_lockfile(cfg) } else { local_lockfile(cfg) };
    pw::write_lockfile(&lockfile, &o.name)?;
    out::out(&format!("Switched to workspace \"{}\" {}", o.name, if o.global { "globally" } else { "locally" }));
    Ok(0)
}

/// `auth readonly <name> [--off]`: ts/profiles.ts setReadonly.
fn cmd_readonly(cfg: &Config, o: ReadonlyOpts) -> Result<i32, HandBack> {
    cfg.check_workspace(o.workspace.as_deref())?;
    let mut store = Store::load(&cfg.home())?;
    if !store.has(&o.name)? {
        fail(&format!("Profile not found: {}", o.name));
    }
    store.set_readonly(&o.name, !o.off)?;
    out::out(&if o.off {
        format!("Workspace \"{}\" is writable again", o.name)
    } else {
        format!("Workspace \"{}\" is now read-only (clear with: slack auth readonly {} --off)", o.name, o.name)
    });
    Ok(0)
}

/// `auth logout <name>` (`rm`, `remove`).
fn cmd_logout(cfg: &Config, o: NameOpts) -> Result<i32, HandBack> {
    cfg.check_workspace(o.workspace.as_deref())?;
    let mut store = Store::load(&cfg.home())?;
    if !store.has(&o.name)? {
        fail(&format!("Profile not found: {}", o.name));
    }
    store.remove(&o.name);
    store.save()?;
    out::out(&format!("Removed workspace \"{}\"", o.name));
    Ok(0)
}

/// `login` and `auth login`: ts/auth.ts cmdAuthLogin up to its token paths.
/// The profiles it lists first are held with stderr until the answer is
/// certain to be given here.
fn cmd_login(cfg: &Config, o: LoginOpts) -> Result<i32, HandBack> {
    cfg.check_workspace(o.workspace.as_deref())?;
    let existing = listed(cfg)?;
    if !existing.is_empty() {
        out::out_held("Currently logged in:");
        for Listed { name, profile, current } in &existing {
            let user = if js::truthy(profile.get("user")) { field(profile, "user") } else { "unknown".into() };
            out::out_held(&format!("  {} {name}  {}  ({user})", if *current { "*" } else { " " }, field(profile, "team")));
        }
        out::out_held("");
        out::out_held("Adding another workspace:");
        out::out_held("");
    }
    if [o.from_chrome, o.from_firefox, o.from_all].iter().filter(|f| **f).count() > 1 {
        fail("Choose only one browser source: --from-chrome, --from-firefox, or --from-all.");
    }
    if o.from_desktop || o.from_chrome || o.from_firefox || o.from_all {
        // Each import reads the Slack app's or a browser's files.
        return auth_import::login_from(cfg, &o);
    }
    match o.token.as_deref() {
        Some(t) if !t.is_empty() => save_token(cfg, t, o.name.as_deref()),
        _ => match piped_token()? {
            Some(t) => save_token(cfg, &t, o.name.as_deref()),
            None => auth_import::wizard(cfg, &o),
        },
    }
}

// ─────────────────────────────── stdin ───────────────────────────────

thread_local! {
    /// What was read from stdin, for a hand-back to give the JavaScript.
    static STDIN: RefCell<Option<Vec<u8>>> = const { RefCell::new(None) };
}

/// All of stdin, as `for await (const chunk of process.stdin)` reads it and
/// `Buffer#toString("utf8")` decodes it. A stdin that is closed or a
/// directory is the JavaScript's to report.
fn read_stdin() -> Result<String, HandBack> {
    // On Windows bun's `for await (const chunk of process.stdin)` is the
    // JavaScript's to read (rs/src/escapes.rs stdin_bytes says why).
    if !cfg!(unix) {
        return Err(HandBack);
    }
    #[cfg(unix)]
    {
        use std::os::fd::AsFd;
        let fd = std::io::stdin().as_fd().try_clone_to_owned().map_err(|_| HandBack)?;
        if std::fs::File::from(fd).metadata().map_err(|_| HandBack)?.is_dir() {
            return Err(HandBack);
        }
    }
    let mut bytes = Vec::new();
    let read = std::io::stdin().lock().read_to_end(&mut bytes);
    STDIN.with(|s| *s.borrow_mut() = Some(bytes.clone()));
    read.map_err(|_| HandBack)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// Before a hand-back: what was read from stdin, at fd 0 again, for the
/// JavaScript to read from the start. An unlinked temporary file holds it.
/// Elsewhere the JavaScript is a child process, fed it through a pipe.
fn give_back_stdin() {
    let Some(bytes) = STDIN.with(|s| s.borrow_mut().take()) else { return };
    #[cfg(not(unix))]
    js_fallback::feed_stdin(bytes);
    #[cfg(unix)]
    {
        use std::io::{Seek, Write};
        use std::os::fd::AsRawFd;
        use std::os::unix::fs::OpenOptionsExt;
        let dir = std::env::temp_dir();
        for n in 0..100 {
            let path = dir.join(format!(".slack-hub-stdin-{}-{n}", std::process::id()));
            let mut file = match std::fs::OpenOptions::new().read(true).write(true).create_new(true).mode(0o600).open(&path) {
                Ok(f) => f,
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(_) => break,
            };
            let _ = std::fs::remove_file(&path);
            if file.write_all(&bytes).is_ok() && file.rewind().is_ok() {
                // SAFETY: dup2 on two open descriptors; fd 0 is replaced.
                if unsafe { libc::dup2(file.as_raw_fd(), 0) } == 0 {
                    return;
                }
            }
            break;
        }
        out::err("slack: stdin was read and cannot be given to the JavaScript; rerun with SLACK_HUB_NO_NATIVE=1");
        out::exit(1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::yargs::handler_argv;

    /// The handler's argv for `slack <args>`, when yargs finds nothing wrong.
    fn argv(args: &[&str]) -> Option<Argv> {
        handler_argv(args)
    }

    #[test]
    fn slugify_is_the_typescripts() {
        assert_eq!(slugify("Acme Corp!"), "acme-corp");
        assert_eq!(slugify("--A--b--"), "a-b");
        assert_eq!(slugify("-"), "");
        assert_eq!(slugify(""), "");
        assert_eq!(slugify("日本"), "");
        assert_eq!(slugify("\u{212A}elvin \u{130}"), "kelvin-i");
        assert_eq!(slugify("x日本y"), "x-y");
    }

    #[test]
    fn token_values() {
        let p = |a: &[&str]| argv(&[&["auth", "token"], a].concat()).and_then(|v| token_opts(&v).ok()).map(|o| (o.token, o.name, o.workspace));
        assert_eq!(p(&[]), Some((None, None, None)));
        assert_eq!(p(&["--token", "xoxp-1", "--name", "n"]), Some((Some("xoxp-1".into()), Some("n".into()), None)));
        assert_eq!(p(&["--token", ""]), Some((Some(String::new()), None, None)));
        assert_eq!(p(&["--token="]), Some((Some(String::new()), None, None)));
        assert_eq!(p(&["-w", "a", "--token"]), Some((Some(String::new()), None, Some("a".into()))));
        // As yargs reads it: `--token` takes no option as its value.
        assert_eq!(p(&["--token", "--name", "x"]), Some((Some(String::new()), Some("x".into()), None)));
        for bad in [&["--token", "a", "--token", "b"][..], &["x"], &["--help"]] {
            assert!(p(bad).is_none(), "{bad:?}");
        }
    }

    #[test]
    fn other_values() {
        let login = argv(&["login", "--token", "t", "--yes", "--from-chrome"]).and_then(|v| login_opts(&v).ok());
        assert!(login.is_some_and(|o| o.yes && o.from_chrome && !o.from_all));
        assert!(argv(&["auth", "login", "--token", "t"]).and_then(|v| login_opts(&v).ok()).is_some_and(|o| o.token.as_deref() == Some("t")));
        assert!(argv(&["auth", "save", "-w", "a"]).is_none());
        assert_eq!(argv(&["auth", "save", "--envfile", ".env.local"]).and_then(|v| save_opts(&v).ok()).map(|o| o.envfile), Some(".env.local".into()));
        assert!(argv(&["auth", "use", "a", "-g"]).and_then(|v| name_opts(&v).ok()).is_some_and(|o| o.global && o.name == "a"));
        assert!(argv(&["auth", "logout", "a"]).and_then(|v| name_opts(&v).ok()).is_some_and(|o| !o.global && o.name == "a"));
        assert!(argv(&["auth", "logout", "-g", "a"]).is_none());
        assert!(argv(&["auth", "use"]).is_none());
        assert!(argv(&["auth", "use", "a", "b"]).is_none());
        assert!(argv(&["auth", "ls", "x"]).is_none());
    }

    #[test]
    fn bare_auth_prints_the_generated_help() {
        let help = yargs::help_text(&["auth".to_string()]).expect("in the table");
        assert!(help.starts_with("slack auth\n\nAuthentication and workspace management\n\nCommands:\n"));
        assert!(help.ends_with("  -h, --help       Show help                                           [boolean]"));
    }
}
