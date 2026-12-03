//! `slack auth …` and `slack login`, where they need no prompt: ts/cli.ts's
//! `auth` group (8483-8653) and hidden `login` (8891), ts/auth.ts saveToken,
//! cmdAuthToken, cmdAuthTokens, cmdAuthSave and cmdAuthLogin's token paths,
//! writing through profiles_write.rs.
//!
//! What would prompt stays with the JavaScript: a wizard (stdin is a
//! terminal), `auth app`, the desktop and browser imports, `auth cookie` and
//! `auth firefox`; so does every argument shape not parsed here, and `--help`.
//!
//! A piped token is read before it is known whether the answer can be given
//! here: auth.test may get no answer, or one that is not JSON, which the
//! JavaScript reports in its runtime's words. A hand-back after reading
//! stdin gives the JavaScript the same stdin again (`give_back_stdin`).

use crate::api::{Api, Fail};
use crate::cli::{self, Kind, Opt, GLOBAL};
use crate::config::{Config, HandBack};
use crate::profiles_write::{self as pw, Listed, Store};
use crate::{js, js_fallback, out};
use serde_json::{Map, Value};
use std::cell::RefCell;
use std::io::{IsTerminal, Read};
use std::path::{Path, PathBuf};

/// What yargs prints for a bare `slack auth` (its `$0` command calls
/// `showHelp()`): on stderr, 80 columns wide, in English.
const AUTH_HELP: &str = "\
slack auth\n\
\n\
Authentication and workspace management\n\
\n\
Commands:\n\
\x20 slack auth token          Print the active token (or save one with --token)\n\
\x20 slack auth env            Print active workspace credentials in dotenv format\n\
\x20 slack auth app            Create a new Slack app and obtain a token (guided\n\
\x20                           wizard)\n\
\x20 slack auth login          Log in: interactive wizard, or a source (chrome,\n\
\x20                           firefox)\n\
\x20 slack auth tokens         Print the selected credentials as dotenv assignments\n\
\x20 slack auth save           Save the active profile token and cookie to an env\n\
\x20                           file\n\
\x20 slack auth ls             Show auth status                   [aliases: status]\n\
\x20 slack auth use <name>     Switch active workspace\n\
\x20 slack auth logout <name>  Remove a workspace             [aliases: rm, remove]\n\
\x20 slack auth cookie         Attach a Chrome xoxd cookie to a workspace\n\
\x20                           (macOS/Linux/Windows). To import workspaces, use:\n\
\x20                           slack auth login chrome            [aliases: chrome]\n\
\x20 slack auth firefox        Attach Firefox browser xoxd cookie to a workspace\n\
\x20                           (all platforms)\n\
\n\
Options:\n\
\x20     --version    Show version number                                 [boolean]\n\
\x20 -w, --workspace  Workspace name                                       [string]\n\
\x20     --as-user    Act as the user session on purpose (not accepted for writes\n\
\x20                  from inside an agent: name the person with slack @<who>)\n\
\x20                                                                      [boolean]\n\
\x20 -h, --help       Show help                                           [boolean]";

const TOKEN: Opt = Opt { names: &["--token"], kind: Kind::Name };
const NAME: Opt = Opt { names: &["--name"], kind: Kind::Name };
const ENVFILE: Opt = Opt { names: &["--envfile"], kind: Kind::Name };
/// `auth use -g`: the global lockfile.
const GLOBAL_LOCK: Opt = Opt { names: &["-g"], kind: Kind::Flag };
const YES: Opt = Opt { names: &["--yes"], kind: Kind::Flag };
const FROM_DESKTOP: Opt = Opt { names: &["--from-desktop"], kind: Kind::Flag };
const FROM_CHROME: Opt = Opt { names: &["--from-chrome"], kind: Kind::Flag };
const FROM_FIREFOX: Opt = Opt { names: &["--from-firefox"], kind: Kind::Flag };
const FROM_ALL: Opt = Opt { names: &["--from-all"], kind: Kind::Flag };

// ─────────────────────────────── arguments ───────────────────────────────

/// `-w`/`--workspace`, the only option of `auth env`, `ls`, `tokens`
/// (which declares its own, the same) and of bare `auth`.
struct WorkspaceOpts {
    workspace: Option<String>,
}

fn parse_workspace(args: &[String]) -> Option<WorkspaceOpts> {
    let p = cli::parse(args, &[&GLOBAL[0], &GLOBAL[1]], 0)?;
    Some(WorkspaceOpts { workspace: p.values[0].clone() })
}

/// `--token ""`, `--token=` and a `--token` at the end: the empty token,
/// which reads stdin. cli::parse takes no empty value, so they are taken out
/// first; `Some((rest, true))` when one was there.
fn take_empty_token(args: &[String]) -> Option<(Vec<String>, bool)> {
    let (mut rest, mut empty, mut i) = (Vec::new(), false, 0);
    while i < args.len() {
        let a = args[i].as_str();
        let n = match a {
            "--token=" => 1,
            "--token" if args.get(i + 1).is_none_or(|v| v.is_empty()) => 2,
            _ => 0,
        };
        if n == 0 {
            rest.push(args[i].clone());
            i += 1;
            continue;
        }
        if empty {
            return None;
        }
        empty = true;
        i += n;
    }
    Some((rest, empty))
}

/// `auth token [--token t] [--name n]`. `token` is `Some("")` for the empty one.
struct TokenOpts {
    token: Option<String>,
    name: Option<String>,
    workspace: Option<String>,
}

fn parse_token(args: &[String]) -> Option<TokenOpts> {
    let (rest, empty) = take_empty_token(args)?;
    let p = cli::parse(&rest, &[&TOKEN, &NAME, &GLOBAL[0], &GLOBAL[1]], 0)?;
    if empty && p.values[0].is_some() {
        return None;
    }
    Some(TokenOpts {
        token: if empty { Some(String::new()) } else { p.values[0].clone() },
        name: p.values[1].clone(),
        workspace: p.values[2].clone(),
    })
}

/// `login` and `auth login` (its `$0`): the token and the import sources.
struct LoginOpts {
    token: Option<String>,
    name: Option<String>,
    yes: bool,
    from_desktop: bool,
    from_chrome: bool,
    from_firefox: bool,
    from_all: bool,
    workspace: Option<String>,
}

fn parse_login(args: &[String]) -> Option<LoginOpts> {
    let (rest, empty) = take_empty_token(args)?;
    let opts = [&TOKEN, &NAME, &YES, &FROM_DESKTOP, &FROM_CHROME, &FROM_FIREFOX, &FROM_ALL, &GLOBAL[0], &GLOBAL[1]];
    let p = cli::parse(&rest, &opts, 0)?;
    if empty && p.values[0].is_some() {
        return None;
    }
    let on = |i: usize| p.values[i].is_some();
    Some(LoginOpts {
        token: if empty { Some(String::new()) } else { p.values[0].clone() },
        name: p.values[1].clone(),
        yes: on(2),
        from_desktop: on(3),
        from_chrome: on(4),
        from_firefox: on(5),
        from_all: on(6),
        workspace: p.values[7].clone(),
    })
}

/// `auth save --envfile f [-w name]`.
struct SaveOpts {
    envfile: String,
    workspace: Option<String>,
}

fn parse_save(args: &[String]) -> Option<SaveOpts> {
    let p = cli::parse(args, &[&ENVFILE, &GLOBAL[0], &GLOBAL[1]], 0)?;
    Some(SaveOpts { envfile: p.values[0].clone()?, workspace: p.values[1].clone() })
}

/// `auth use <name> [-g]` and `auth logout <name>` (`-g` is `use`'s only).
struct NameOpts {
    name: String,
    global: bool,
    workspace: Option<String>,
}

fn parse_name(args: &[String], with_g: bool) -> Option<NameOpts> {
    let p = if with_g {
        cli::parse(args, &[&GLOBAL[0], &GLOBAL[1], &GLOBAL_LOCK], 1)?
    } else {
        cli::parse(args, &[&GLOBAL[0], &GLOBAL[1]], 1)?
    };
    Some(NameOpts {
        name: p.positionals.into_iter().next()?,
        global: with_g && p.values[2].is_some(),
        workspace: p.values[0].clone(),
    })
}

// ─────────────────────────────── dispatch ───────────────────────────────

/// `slack auth …`; `args[0]` is `auth`.
pub fn run(args: &[String]) -> ! {
    let rest = &args[1..];
    serve(|| match rest.first().map(String::as_str) {
        Some("token") => token(parse_token(&rest[1..]).ok_or(HandBack)?),
        Some("env") => env(parse_workspace(&rest[1..]).ok_or(HandBack)?),
        Some("tokens") => tokens(parse_workspace(&rest[1..]).ok_or(HandBack)?),
        Some("save") => save(parse_save(&rest[1..]).ok_or(HandBack)?),
        Some("ls" | "status") => ls(parse_workspace(&rest[1..]).ok_or(HandBack)?),
        Some("use") => use_(parse_name(&rest[1..], true).ok_or(HandBack)?),
        Some("logout" | "rm" | "remove") => logout(parse_name(&rest[1..], false).ok_or(HandBack)?),
        Some("login") => login(parse_login(&rest[1..]).ok_or(HandBack)?),
        _ => help(parse_workspace(rest).ok_or(HandBack)?),
    })
}

/// The hidden `slack login`; `args[0]` is `login`.
pub fn run_login(args: &[String]) -> ! {
    serve(|| login(parse_login(&args[1..]).ok_or(HandBack)?))
}

/// Runs a command that prints as it goes and returns its exit code, or hands
/// the invocation back: when it says so, or panics before its first write.
fn serve(command: impl FnOnce() -> Result<i32, HandBack>) -> ! {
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

fn listed(cfg: &Config) -> Result<Vec<Listed>, HandBack> {
    Ok(Store::load(&cfg.home())?.list(current(cfg).as_deref()))
}

/// `${value}` of a profile's field.
fn field(profile: &Map<String, Value>, key: &str) -> String {
    js::to_string(profile.get(key))
}

// ─────────────────────────────── commands ───────────────────────────────

/// Bare `slack auth`: the group's help on stderr, exit 0. Only as yargs lays
/// it out off a terminal (80 columns; on one, the terminal's width) and in
/// English (y18n picks the strings from LC_ALL, LC_MESSAGES, LANG, LANGUAGE).
fn help(o: WorkspaceOpts) -> Result<i32, HandBack> {
    let cfg = Config::load_for(o.workspace.as_deref())?;
    if std::io::stdout().is_terminal() {
        return Err(HandBack);
    }
    let locale = ["LC_ALL", "LC_MESSAGES", "LANG", "LANGUAGE"].iter().find_map(|k| cfg.env.truthy(k)).unwrap_or("en_US");
    // `locale.replace(/[.:].*/, "")`, whose `.` stops at a line break.
    if locale.contains(['\n', '\r', '\u{2028}', '\u{2029}']) {
        return Err(HandBack);
    }
    let locale = locale.split(['.', ':']).next().unwrap_or("");
    if !(locale == "C" || locale == "POSIX" || locale == "en" || locale.starts_with("en_")) {
        return Err(HandBack);
    }
    out::err(AUTH_HELP);
    Ok(0)
}

/// `auth token`: the active token, or with `--token` the token saved.
fn token(o: TokenOpts) -> Result<i32, HandBack> {
    let cfg = Config::load_for(o.workspace.as_deref())?;
    match o.token.as_deref() {
        None => {
            let t = resolve_token(&cfg, o.workspace.as_deref())?;
            out::out(&t);
            Ok(0)
        }
        // ts/auth.ts cmdAuthToken.
        Some(t) if !t.is_empty() => save_token(&cfg, t, o.name.as_deref()),
        Some(_) => {
            let t = piped_token()?;
            save_token(&cfg, &t, o.name.as_deref())
        }
    }
}

/// The token piped to stdin, trimmed; a terminal is the wizard's.
fn piped_token() -> Result<String, HandBack> {
    if std::io::stdin().is_terminal() {
        return Err(HandBack);
    }
    let text = read_stdin()?;
    let t = js::trim(&text);
    if t.is_empty() {
        fail("No token provided on stdin.");
    }
    Ok(t.to_string())
}

/// ts/auth.ts saveToken without a readline: verify with auth.test, then
/// add the profile to profiles.json under `--name` or the team's slug.
fn save_token(cfg: &Config, token: &str, name_override: Option<&str>) -> Result<i32, HandBack> {
    // profiles.json's mode, as on Linux and macOS.
    if !cfg!(unix) {
        return Err(HandBack);
    }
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
fn slugify(s: &str) -> String {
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
fn env(o: WorkspaceOpts) -> Result<i32, HandBack> {
    let ws = o.workspace.as_deref();
    let cfg = Config::load_for(ws)?;
    let token = resolve_token(&cfg, ws)?;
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
fn tokens(o: WorkspaceOpts) -> Result<i32, HandBack> {
    let ws = o.workspace.as_deref();
    let cfg = Config::load_for(ws)?;
    let format = |name: &str, value: &str| -> String {
        if value.contains(['\r', '\n']) {
            fail(&format!("Invalid newline in {name}."));
        }
        let plain = !value.is_empty() && value.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'=' | b'-'));
        if plain { format!("{name}={value}") } else { format!("{name}={}", js::stringify_pretty(&Value::String(value.to_string()))) }
    };
    let mut lines = vec![format("SLACK_TOKEN", &resolve_token(&cfg, ws)?)];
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

/// `auth ls` (`status`).
fn ls(o: WorkspaceOpts) -> Result<i32, HandBack> {
    let cfg = Config::load_for(o.workspace.as_deref())?;
    let profiles = listed(&cfg)?;
    if profiles.is_empty() {
        out::out("No workspaces configured. Run: slack auth login");
        return Ok(0);
    }
    for Listed { name, profile, current } in &profiles {
        let url = js::coalesce(profile.get("url"), None).map(|u| js::to_string(Some(u))).unwrap_or_default();
        out::out(&format!("{}{name}  {}  ({})  {url}", if *current { "* " } else { "  " }, field(profile, "team"), field(profile, "user")));
    }
    Ok(0)
}

/// `auth save --envfile f`: ts/auth.ts cmdAuthSave.
fn save(o: SaveOpts) -> Result<i32, HandBack> {
    // path.resolve and the chmods are those of Linux and macOS.
    if !cfg!(unix) {
        return Err(HandBack);
    }
    let ws = o.workspace.as_deref();
    let cfg = Config::load_for(ws)?;
    let profiles = listed(&cfg)?;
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
    let path = pw::resolve(&cfg.cwd, &o.envfile);
    pw::save_to_env_file(Path::new(&path), &[("SLACK_TOKEN", token.as_str()), ("SLACK_COOKIE", cookie.as_str())])?;
    out::out(&format!("Saved token and cookie for workspace \"{name}\" to {path}"));
    Ok(0)
}

/// `auth use <name> [-g]`: the `.slack-cli/` of the working directory is
/// made first, also when the name turns out not to be a profile.
fn use_(o: NameOpts) -> Result<i32, HandBack> {
    if !cfg!(unix) {
        return Err(HandBack);
    }
    let cfg = Config::load_for(o.workspace.as_deref())?;
    let store = Store::load(&cfg.home())?;
    let known = store.has(&o.name)?;
    if !o.global {
        pw::ensure_slack_cli_dir(&cfg.cwd.join(".slack-cli"))?;
    }
    if !known {
        fail(&format!("Profile not found: {}", o.name));
    }
    let lockfile = if o.global { global_lockfile(&cfg) } else { local_lockfile(&cfg) };
    pw::write_lockfile(&lockfile, &o.name)?;
    out::out(&format!("Switched to workspace \"{}\" {}", o.name, if o.global { "globally" } else { "locally" }));
    Ok(0)
}

/// `auth logout <name>` (`rm`, `remove`).
fn logout(o: NameOpts) -> Result<i32, HandBack> {
    if !cfg!(unix) {
        return Err(HandBack);
    }
    let cfg = Config::load_for(o.workspace.as_deref())?;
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
fn login(o: LoginOpts) -> Result<i32, HandBack> {
    if !cfg!(unix) {
        return Err(HandBack);
    }
    let cfg = Config::load_for(o.workspace.as_deref())?;
    let existing = listed(&cfg)?;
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
        // Each import reads the Slack app's or a browser's files: the
        // JavaScript's, unless it refuses first.
        let browser = o.from_chrome || o.from_firefox || o.from_all;
        if browser && !o.yes && !std::io::stdin().is_terminal() {
            fail("Reading browser profiles requires confirmation. Re-run interactively or pass --yes.");
        }
        return Err(HandBack);
    }
    match o.token.as_deref() {
        Some(t) if !t.is_empty() => save_token(&cfg, t, o.name.as_deref()),
        _ => {
            let t = piped_token()?;
            save_token(&cfg, &t, o.name.as_deref())
        }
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
fn give_back_stdin() {
    let Some(bytes) = STDIN.with(|s| s.borrow_mut().take()) else { return };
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
    }
    out::err("slack: stdin was read and cannot be given to the JavaScript; rerun with SLACK_HUB_NO_NATIVE=1");
    out::exit(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(args: &[&str]) -> Vec<String> {
        args.iter().map(|s| s.to_string()).collect()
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
    fn token_shapes() {
        let p = |a: &[&str]| parse_token(&v(a)).map(|o| (o.token, o.name, o.workspace));
        assert_eq!(p(&[]), Some((None, None, None)));
        assert_eq!(p(&["--token", "xoxp-1", "--name", "n"]), Some((Some("xoxp-1".into()), Some("n".into()), None)));
        assert_eq!(p(&["--token", ""]), Some((Some(String::new()), None, None)));
        assert_eq!(p(&["--token="]), Some((Some(String::new()), None, None)));
        assert_eq!(p(&["-w", "a", "--token"]), Some((Some(String::new()), None, Some("a".into()))));
        for bad in [&["--token", "", "--token", "x"][..], &["--token", "--name", "x"], &["--name", "", "--token", "x"], &["x"], &["--token", "a", "--token", "b"], &["--help"]] {
            assert!(p(bad).is_none(), "{bad:?}");
        }
    }

    #[test]
    fn other_shapes() {
        assert!(parse_login(&v(&["--token", "t", "--yes", "--from-chrome"])).is_some_and(|o| o.yes && o.from_chrome && !o.from_all));
        assert!(parse_login(&v(&["chrome"])).is_none());
        assert!(parse_save(&v(&["-w", "a"])).is_none());
        assert_eq!(parse_save(&v(&["--envfile", ".env.local"])).map(|o| o.envfile), Some(".env.local".into()));
        assert!(parse_name(&v(&["a", "-g"]), true).is_some_and(|o| o.global && o.name == "a"));
        assert!(parse_name(&v(&["-g", "a"]), false).is_none());
        assert!(parse_name(&v(&[]), true).is_none());
        assert!(parse_name(&v(&["a", "b"]), true).is_none());
        assert!(parse_workspace(&v(&["x"])).is_none());
    }
}
