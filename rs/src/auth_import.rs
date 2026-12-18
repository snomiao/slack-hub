//! The rest of `slack auth`: what reads the Slack app's or a browser's
//! session (`auth login chrome`, `auth login firefox`, `auth cookie`, `auth
//! firefox`, `auth login --from-*`), and what prompts (`auth app`, the login
//! wizard on a terminal, `auth token --token ""` on a terminal): ts/auth.ts
//! cmdAuthLoginChrome, cmdAuthFirefox, cmdAuthChrome, cmdAuthApp,
//! cmdAuthLogin, loginExisting, loginNewApp, saveToken, importFromDesktop
//! and saveImportedSessions, over rs/src/browser (the readers) and
//! rs/src/readline.rs (the prompts).
//!
//! The same on every system, as the TypeScript branches on
//! `process.platform`: on Windows the Slack app's and Firefox's files are
//! under APPDATA, Chrome has no user data folder the TypeScript reads (so no
//! session is ever found there), and `auth cookie` takes Windows' own path
//! (pickChromeCookieWindows, which ends where that finds no session).

use crate::api::Fail;
use crate::auth::{self, field, flag, listed, slugify, string, LoginOpts};
use crate::browser::scan::Session;
use crate::browser::{chrome, desktop, firefox, Fault, Platform, PLATFORM};
use crate::config::{Config, HandBack};
use crate::middleware::Ready;
use crate::profiles_write::{self as pw, Listed, Store};
use crate::readline::Rl;
use crate::yargs::Argv;
use crate::{cli, js, out};
use serde_json::{json, Map, Value};
use std::io::IsTerminal;
use std::path::Path;

// ─────────────────────────────── handlers ───────────────────────────────

/// `auth app [--bot]`.
pub fn app(ready: &Ready, argv: &Argv) -> ! {
    auth::serve(|| {
        // `opts.bot !== undefined ? (opts.bot ? "bot" : "user")`.
        let bot = match argv.get("bot") {
            None | Some(Value::Null) => None,
            b => Some(js::truthy(b)),
        };
        check(&ready.cfg, argv)?;
        cmd_app(&ready.cfg, bot)
    })
}

/// `auth login chrome [-p profile]`.
pub fn login_chrome(ready: &Ready, argv: &Argv) -> ! {
    auth::serve(|| {
        let profile = string(argv, "profile");
        check(&ready.cfg, argv)?;
        cmd_login_chrome(&ready.cfg, profile.as_deref())
    })
}

/// `auth login firefox [-w name]`: cmdAuthFirefox without `yes` (ts/cli.ts
/// does not pass `--yes` on).
pub fn login_firefox(ready: &Ready, argv: &Argv) -> ! {
    auth::serve(|| {
        let workspace = string(argv, "workspace");
        check(&ready.cfg, argv)?;
        cmd_firefox(&ready.cfg, workspace.as_deref(), false)
    })
}

/// `auth firefox [-w name] [--yes]`.
pub fn firefox(ready: &Ready, argv: &Argv) -> ! {
    auth::serve(|| {
        let workspace = string(argv, "workspace");
        let yes = flag(argv, "yes");
        check(&ready.cfg, argv)?;
        cmd_firefox(&ready.cfg, workspace.as_deref(), yes)
    })
}

/// `auth cookie` (`chrome`) `[-w name] [-p profile] [--yes]`.
pub fn cookie(ready: &Ready, argv: &Argv) -> ! {
    auth::serve(|| {
        let workspace = string(argv, "workspace");
        // Only Windows reads `--profile` (ts/auth.ts pickChromeCookieWindows).
        let profile = string(argv, "profile");
        let yes = flag(argv, "yes");
        check(&ready.cfg, argv)?;
        cmd_cookie(&ready.cfg, workspace.as_deref(), profile.as_deref(), yes)
    })
}

/// What every command here checks first: the global `-w`.
fn check(cfg: &Config, argv: &Argv) -> Result<(), HandBack> {
    cfg.check_workspace(string(argv, "workspace").as_deref())
}

/// A reader's Error, thrown in the handler: its message, exit 1.
fn stop<T>(f: Fault) -> T {
    match f {
        Fault::Throw(m) => fail(&m),
    }
}

/// An Error thrown in the handler: its message, exit 1.
fn fail(m: &str) -> ! {
    cli::fail(m)
}

/// `console.log(line)`, held (with stderr) until the command commits.
fn say(line: &str) {
    out::out_held(line);
}

/// `console.error(line)`.
fn warn(line: &str) {
    out::err(line);
}

fn stdin_is_tty() -> bool {
    std::io::stdin().is_terminal()
}

/// `createInterface({ input: process.stdin, output: process.stdout })`.
/// Nothing is read until a question is asked.
fn interface(cfg: &Config) -> Rl {
    Rl::new(cfg.env.get("TERM"))
}

/// ts/auth.ts ask: the answer, trimmed; a rejected question is thrown.
fn ask(rl: &mut Rl, q: &str) -> String {
    match rl.question(q) {
        Ok(a) => js::trim(&a).to_string(),
        Err(m) => fail(&m),
    }
}

/// `parseInt(choice, 10) - 1` as an index into `n` things.
fn choice_index(choice: &str, n: usize) -> Option<usize> {
    let i = js::parse_int(choice) - 1.0;
    (!i.is_nan() && i >= 0.0 && i < n as f64).then_some(i as usize)
}

/// allowBrowserProfileRead: `--yes`, else the answer to a [y/N] question.
fn allow_browser_read(rl: Option<&mut Rl>, yes: bool) -> bool {
    if yes {
        return true;
    }
    let Some(rl) = rl else { return false };
    let a = ask(rl, "Read local browser profiles and Slack session cookies? [y/N]: ");
    a.eq_ignore_ascii_case("y") || a.eq_ignore_ascii_case("yes")
}

// ─────────────────────────────── profiles.json ───────────────────────────────

/// addProfile(name, profile): loaded, changed and saved, each time.
fn add_profile(cfg: &Config, name: &str, profile: Map<String, Value>) {
    let mut store = Store::load(&cfg.home());
    store.add(name, profile).unwrap_or_else(|m| fail(m));
    store.save()
}

/// setCookie(name, cookie).
fn set_cookie(cfg: &Config, name: &str, cookie: &str) {
    let mut store = Store::load(&cfg.home());
    store.set_cookie(name, cookie).unwrap_or_else(|m| fail(&m));
    store.save()
}

/// setUserCookie(identity, cookie, source).
fn set_user_cookie(cfg: &Config, identity: &str, cookie: &str, source: &str) {
    let mut store = Store::load(&cfg.home());
    store.set_user_cookie(identity, cookie, Some(source)).unwrap_or_else(|m| fail(m));
    store.save()
}

/// `p.profile.team`, as `${}` prints it.
fn team_of(p: &Listed) -> String {
    field(&p.profile, "team")
}

/// The workspace a cookie goes to (cmdAuthChrome and cmdAuthFirefox): the
/// one named, the only one, the active one, or the one chosen.
fn pick_workspace(cfg: &Config, profiles: &[Listed], workspace: Option<&str>) -> String {
    if let Some(w) = workspace.filter(|w| !w.is_empty()) {
        if !profiles.iter().any(|p| p.name == w) {
            warn(&format!("Workspace \"{w}\" not found. Available: {}", profiles.iter().map(|p| p.name.as_str()).collect::<Vec<_>>().join(", ")));
            out::exit(1);
        }
        return w.to_string();
    }
    if profiles.len() == 1 {
        return profiles[0].name.clone();
    }
    if let Some(current) = profiles.iter().find(|p| p.current) {
        say(&format!("Using active workspace: {}", current.name));
        return current.name.clone();
    }
    say("Multiple workspaces found. Choose one:");
    for (i, p) in profiles.iter().enumerate() {
        say(&format!("  {}) {}  ({})", i + 1, p.name, team_of(p)));
    }
    let mut rl = interface(cfg);
    let choice = ask(&mut rl, "Choice: ");
    rl.close();
    match choice_index(&choice, profiles.len()) {
        Some(i) => profiles[i].name.clone(),
        None => {
            warn("Invalid choice.");
            out::exit(1)
        }
    }
}

// ─────────────────────────────── auth firefox ───────────────────────────────

/// cmdAuthFirefox: the Firefox `d` cookie, attached to a workspace.
fn cmd_firefox(cfg: &Config, workspace: Option<&str>, yes: bool) -> Result<i32, HandBack> {
    let profiles = listed(cfg);
    if profiles.is_empty() {
        warn("No workspaces configured. Run: slack auth login");
        return Ok(1);
    }
    let name = pick_workspace(cfg, &profiles, workspace);
    if !confirm_browser_read(cfg, yes) {
        return Ok(0);
    }
    say("Scanning Firefox profiles for Slack session...");
    let candidates = firefox::discover_cookies(cfg).unwrap_or_else(stop);
    if candidates.is_empty() {
        warn("No Slack session found in Firefox. Possible reasons:");
        warn("  - Firefox is not installed");
        warn("  - You are not logged in to Slack in Firefox");
        return Ok(1);
    }
    let cookie = if candidates.len() == 1 {
        say(&format!("Found session in Firefox profile: {}", candidates[0].profile_name));
        candidates[0].cookie.clone()
    } else {
        say("Multiple Firefox profiles have a Slack session. Choose one:");
        for (i, c) in candidates.iter().enumerate() {
            say(&format!("  {}) {}  [{}]", i + 1, c.profile_name, c.profile_dir));
        }
        let mut rl = interface(cfg);
        let choice = ask(&mut rl, "Choice: ");
        rl.close();
        match choice_index(&choice, candidates.len()) {
            Some(i) => candidates[i].cookie.clone(),
            None => {
                warn("Invalid choice.");
                return Ok(1);
            }
        }
    };
    set_cookie(cfg, &name, &cookie);
    say(&format!("Saved xoxd cookie to workspace \"{name}\"."));
    say("RTM WebSocket mode is now available: slack tail @you");
    Ok(0)
}

/// The consent cmdAuthChrome and cmdAuthFirefox ask for: `--yes`, else a
/// [y/N] question on a terminal (off one, an error). `false`: cancelled.
fn confirm_browser_read(cfg: &Config, yes: bool) -> bool {
    if !yes && !stdin_is_tty() {
        warn("Reading browser profiles requires confirmation. Re-run interactively or pass --yes.");
        out::exit(1);
    }
    let mut rl = (!yes).then(|| interface(cfg));
    let allowed = allow_browser_read(rl.as_mut(), yes);
    if let Some(rl) = rl.as_mut() {
        rl.close();
    }
    if !allowed {
        say("Browser profile scan cancelled.");
    }
    allowed
}

// ─────────────────────────────── auth cookie ───────────────────────────────

/// `<expr>.startsWith(prefix)` of a profile's token, as JavaScriptCore
/// runs it: a token that is not a string throws its TypeError.
fn token_starts_with(token: Option<&Value>, expr: &str, prefix: &str) -> bool {
    match token {
        Some(Value::String(t)) => t.starts_with(prefix),
        None => fail(&format!("undefined is not an object (evaluating '{expr}.startsWith')")),
        Some(Value::Null) => fail(&format!("null is not an object (evaluating '{expr}.startsWith')")),
        Some(_) => fail(&format!("{expr}.startsWith is not a function. (In '{expr}.startsWith(\"{prefix}\")', '{expr}.startsWith' is undefined)")),
    }
}

/// cmdAuthChrome: Chrome's `d` cookie, decrypted and attached to a
/// workspace; on Windows by pickChromeCookieWindows.
fn cmd_cookie(cfg: &Config, workspace: Option<&str>, profile: Option<&str>, yes: bool) -> Result<i32, HandBack> {
    let profiles = listed(cfg);
    if profiles.is_empty() {
        warn("No workspaces configured. Run: slack auth login");
        return Ok(1);
    }
    let name = pick_workspace(cfg, &profiles, workspace);
    let selected = profiles.iter().find(|p| p.name == name).expect("picked from the list");
    if token_starts_with(selected.profile.get("token"), "selected.profile.token", "xoxb-") {
        warn(&format!(
            "\nWorkspace \"{name}\" uses a bot token (xoxb-). A Chrome session cookie only\naugments a user session token (xoxc-) — it has no effect on a bot token, so user-level\nactions (tail @user, DMs, listing users) would still fail."
        ));
        let users: Vec<&Listed> = profiles
            .iter()
            .filter(|p| {
                let t = p.profile.get("token");
                token_starts_with(t, "p.profile.token", "xoxc-") || token_starts_with(t, "p.profile.token", "xoxp-")
            })
            .collect();
        if let Some(first) = users.first() {
            warn(&format!("  Target a user-token workspace instead: {}", users.iter().map(|p| p.name.as_str()).collect::<Vec<_>>().join(", ")));
            warn(&format!("    slack auth chrome -w {}", first.name));
        } else {
            warn("  Import your Slack desktop user session instead:  slack auth login");
        }
        return Ok(1);
    }
    if PLATFORM == Platform::Windows {
        let cookie = pick_chrome_cookie_windows(cfg, selected, profile);
        set_cookie(cfg, &name, &cookie);
        say(&format!("Saved xoxd cookie to workspace \"{name}\"."));
        say("RTM WebSocket mode is now available: slack tail @you");
        return Ok(0);
    }
    if !confirm_browser_read(cfg, yes) {
        return Ok(0);
    }
    say("Scanning Chrome profiles for Slack session...");
    if PLATFORM == Platform::Mac {
        say("macOS may show a dialog asking for your login password — click Allow.");
    }
    let found = match chrome::discover_cookies(cfg) {
        Ok(d) => d,
        Err(Fault::Throw(m)) => {
            warn(&format!("Failed: {m}"));
            return Ok(1);
        }
    };
    let (candidates, total) = (found.candidates, found.total_profiles);
    if candidates.is_empty() {
        warn(&format!("No Slack session found in Chrome (scanned {total} profile{}). Possible reasons:", if total != 1 { "s" } else { "" }));
        warn("  - You denied the keychain dialog (try running again and click Allow)");
        warn("  - Chrome is not installed or has no Slack session");
        warn("  - You're not logged in to Slack in Chrome");
        return Ok(1);
    }
    let cookie = if candidates.len() == 1 && total <= 1 {
        say(&format!("Found session in Chrome profile: {}", candidates[0].profile_name));
        candidates[0].cookie.clone()
    } else {
        say(&if candidates.len() == 1 {
            format!("Found 1 Slack session across {total} Chrome profiles:")
        } else {
            format!("Found {} Slack sessions across {total} Chrome profiles:", candidates.len())
        });
        for (i, c) in candidates.iter().enumerate() {
            say(&format!("  {}) {}  [{}]", i + 1, c.profile_name, c.profile_dir));
        }
        say("");
        let mut rl = interface(cfg);
        let default = if candidates.len() == 1 { " [Enter=1]" } else { "" };
        let choice = ask(&mut rl, &format!("Choice [1-{}]{default}: ", candidates.len()));
        rl.close();
        let idx = if choice.is_empty() && candidates.len() == 1 { Some(0) } else { choice_index(&choice, candidates.len()) };
        match idx {
            Some(i) => candidates[i].cookie.clone(),
            None => {
                warn("Invalid choice.");
                return Ok(1);
            }
        }
    };
    set_cookie(cfg, &name, &cookie);
    say(&format!("Saved xoxd cookie to workspace \"{name}\"."));
    say("RTM WebSocket mode is now available: slack tail @you");
    Ok(0)
}

/// pickChromeCookieWindows: the Chrome profile that holds the workspace's
/// session (by the team id in its xoxc token, else `--profile`, the only
/// one, or the one chosen), then the elevated (UAC) extraction of its
/// app-bound cookie (browser/win.rs). As in the TypeScript, Chrome's
/// sessions are looked for where discoverChromeSessions looks, which on
/// Windows is nowhere: this ends at "No Slack session found".
fn pick_chrome_cookie_windows(cfg: &Config, selected: &Listed, profile_opt: Option<&str>) -> String {
    let found = chrome::discover_sessions(cfg).unwrap_or_else(stop);
    if found.is_empty() {
        warn("No Slack session found in Chrome. Sign in to Slack in Chrome (app.slack.com) and retry.");
        out::exit(1);
    }
    let token = field(&selected.profile, "token");
    let numeric_team = token.split('-').nth(1);
    let mut chosen = found.iter().find(|p| p.sessions.iter().any(|s| Some(s.team_id.as_str()) == numeric_team));
    if chosen.is_none() {
        if let Some(key) = profile_opt.filter(|p| !p.is_empty()) {
            let numbered = format!("Profile {key}");
            chosen = found.iter().find(|p| p.email_is(key) || p.profile_dir == key || p.profile_dir == numbered);
            if chosen.is_none() {
                let available: Vec<&str> = found.iter().map(|p| p.email.as_deref().unwrap_or(&p.profile_dir)).collect();
                warn(&format!("Chrome profile \"{key}\" has no Slack session. Available: {}", available.join(", ")));
                out::exit(1);
            }
        }
    }
    let chosen = match chosen {
        Some(c) => c,
        None if found.len() == 1 => &found[0],
        None if stdin_is_tty() => {
            say("Multiple Chrome profiles have a Slack session:");
            for (i, p) in found.iter().enumerate() {
                say(&format!("  {}) {}  [{}]", i + 1, p.email_or_label(), p.profile_dir));
            }
            let mut rl = interface(cfg);
            let choice = ask(&mut rl, &format!("Choice [1-{}]: ", found.len()));
            rl.close();
            match choice_index(&choice, found.len()) {
                Some(i) => &found[i],
                None => {
                    warn("Invalid choice.");
                    out::exit(1);
                }
            }
        }
        None => {
            warn("Multiple Chrome profiles have a Slack session — choose one with --profile:");
            for p in &found {
                warn(&format!("  slack auth cookie -w {} --profile \"{}\"", selected.name, p.email.as_deref().unwrap_or(&p.profile_dir)));
            }
            out::exit(1);
        }
    };
    say(&format!("Using Chrome profile: {}  [{}]", chosen.email_or_label(), chosen.profile_dir));
    say("Chrome's cookie is app-bound encrypted; a Windows elevation (UAC) prompt will appear — approve it.");
    match crate::browser::win::extract_slack_xoxd(cfg, &chosen.profile_dir) {
        Ok(cookie) => cookie,
        Err(e) => {
            warn(&format!("\nCould not extract the cookie automatically: {e}"));
            warn("Fallback (manual): Chrome > DevTools (F12) > Application > Cookies > https://app.slack.com > copy the `d` value,");
            warn("then set it via an env file:  SLACK_COOKIE=xoxd-...  (in .slack-hub/.env.local)");
            out::exit(1);
        }
    }
}

// ─────────────────────────────── auth login chrome ───────────────────────────────

fn workspaces(n: usize) -> String {
    format!("({n} workspace{})", if n != 1 { "s" } else { "" })
}

/// cmdAuthLoginChrome: each workspace of one Chrome profile's local storage,
/// added under the profile's account as its identity.
fn cmd_login_chrome(cfg: &Config, profile: Option<&str>) -> Result<i32, HandBack> {
    warn("Scanning Chrome profiles for Slack sessions...");
    let found = chrome::discover_sessions(cfg).unwrap_or_else(stop);
    if found.is_empty() {
        warn("No Slack session found in Chrome.");
        warn("  Open Slack in Chrome (https://app.slack.com) and sign in, then retry.");
        return Ok(1);
    }
    let chosen = if let Some(key) = profile.filter(|p| !p.is_empty()) {
        let numbered = format!("Profile {key}");
        match found.iter().find(|p| p.email_is(key) || p.profile_dir == key || p.profile_dir == numbered) {
            Some(p) => p,
            None => {
                warn(&format!("Chrome profile \"{key}\" has no Slack session. Available:"));
                for p in &found {
                    warn(&format!("  - {}  [{}]  {}", p.email_or_label(), p.profile_dir, workspaces(p.sessions.len())));
                }
                return Ok(1);
            }
        }
    } else if found.len() == 1 {
        &found[0]
    } else if stdin_is_tty() {
        say("Found Slack sessions in multiple Chrome profiles:");
        for (i, p) in found.iter().enumerate() {
            say(&format!("  {}) {}  [{}]  {}", i + 1, p.email_or_label(), p.profile_dir, workspaces(p.sessions.len())));
        }
        let mut rl = interface(cfg);
        let choice = ask(&mut rl, &format!("Choice [1-{}]: ", found.len()));
        rl.close();
        match choice_index(&choice, found.len()) {
            Some(i) => &found[i],
            None => {
                warn("Invalid choice.");
                return Ok(1);
            }
        }
    } else {
        warn("Multiple Chrome profiles have a Slack session — choose one with --profile:");
        for p in &found {
            warn(&format!("  slack auth login chrome --profile \"{}\"", p.email.as_deref().unwrap_or(&p.profile_dir)));
        }
        return Ok(1);
    };
    let identity = chosen.email_or_label().to_string();
    // The cookie at rest: on macOS only, through the Keychain.
    let mut cookie = None;
    if PLATFORM == Platform::Mac {
        match chrome::discover_cookies(cfg) {
            Ok(d) => {
                cookie = d.candidates.iter().find(|c| c.profile_dir == chosen.profile_dir).or(d.candidates.first()).map(|c| c.cookie.clone());
            }
            Err(Fault::Throw(_)) => {}
        }
    }
    if let Some(c) = cookie.as_deref().filter(|c| !c.is_empty()) {
        set_user_cookie(cfg, &identity, c, &format!("chrome:{}", chosen.profile_dir));
    }
    let cookie = cookie.filter(|c| !c.is_empty());
    for s in &chosen.sessions {
        let label = s.team_label();
        let name = slugify(label);
        let mut p = Map::new();
        p.insert("token".into(), json!(s.token));
        p.insert("team".into(), json!(label));
        p.insert("teamId".into(), json!(s.team_id));
        p.insert("url".into(), json!(s.url.clone().unwrap_or_default()));
        p.insert("user".into(), json!(""));
        p.insert("identity".into(), chosen.identity());
        add_profile(cfg, &name, p);
        say(&format!("Added workspace \"{name}\": {label}  (identity: {identity})"));
    }
    say("");
    if cookie.is_some() {
        say(&format!("Captured xoxd cookie for {identity} — shared across its {} workspace(s).", chosen.sessions.len()));
        say("RTM WebSocket mode is now available: slack tail @you");
    } else {
        say("Note: no xoxd cookie captured (LocalStorage yields the token only; the cookie is");
        say("encrypted at rest on this platform). Some features (RTM, drafts, search fallback) need it.");
        say("  Attach it from your live browser — e.g. a CDP read via rech — or paste it:");
        say(&format!("    slack auth cookie --workspace {}", slugify(chosen.sessions[0].team_label())));
    }
    say("");
    say("Select a workspace:  slack auth use <name>   (see: slack auth ls)");
    Ok(0)
}

// ─────────────────────────────── saving a token ───────────────────────────────

/// ts/auth.ts saveToken with a readline (after a prompt): verify with
/// auth.test, ask the workspace's name (unless given) and where to save,
/// then save.
fn save_token(cfg: &Config, rl: &mut Rl, token: &str, name_override: Option<&str>, cookie: Option<&str>) -> Result<i32, HandBack> {
    warn("Verifying token...");
    let api = auth::api(cfg)?;
    let resp = match api.get(token, "auth.test", &[], cookie) {
        Ok(r) => r,
        Err(Fail::HandBack) => return Err(HandBack),
        Err(e) => fail(&e.message()),
    };
    // What arrived on stdin while auth.test was awaited.
    rl.pump();
    let get = |k: &str| js::coalesce(js::get(Some(&resp), k), None).cloned().unwrap_or_else(|| Value::String(String::new()));
    let team = get("team");
    let Value::String(team_name) = &team else { fail(auth::NOT_A_STRING_TEAM) };
    let default_name = slugify(team_name);
    let name = match name_override.filter(|n| !n.is_empty()) {
        Some(n) => n.to_string(),
        None => {
            let input = ask(rl, &format!("Workspace name [{default_name}]: "));
            if input.is_empty() { default_name } else { input }
        }
    };
    say("");
    say("Where to save the token?");
    say("  1) ./.env.local                  (current directory)  [default]");
    say("  2) ./.slack-hub/.env.local       (current directory, slack-specific)");
    say("  3) ~/.slack-hub/.env.local       (global, available everywhere)");
    say("  4) profiles.json                  (multi-workspace: slack auth use)");
    say("");
    let choice = ask(rl, "Choice [1/2/3/4, Enter=1]: ");
    let cwd = cfg.cwd.to_string_lossy().into_owned();
    let file = match choice.as_str() {
        "2" => Some(crate::browser::join(&[&cwd, ".slack-hub", ".env.local"])),
        "3" => Some(crate::browser::join(&[&cfg.homedir().to_string_lossy(), ".slack-hub", ".env.local"])),
        "4" => None,
        _ => Some(crate::browser::join(&[&cwd, ".env.local"])),
    };
    match file {
        None => {
            let user = get("user");
            let mut profile = Map::new();
            profile.insert("token".into(), json!(token));
            profile.insert("team".into(), team.clone());
            profile.insert("teamId".into(), get("team_id"));
            profile.insert("url".into(), get("url"));
            profile.insert("user".into(), user.clone());
            profile.insert("userId".into(), get("user_id"));
            if let Some(c) = cookie.filter(|c| !c.is_empty()) {
                profile.insert("cookie".into(), json!(c));
            }
            add_profile(cfg, &name, profile);
            say(&format!("Saved workspace \"{name}\" to profiles.json: {team_name} ({})", js::to_string(Some(&user))));
            if cfg.env.truthy("SLACK_MCP_XOXP_TOKEN").is_some() {
                say("");
                say("Warning: SLACK_MCP_XOXP_TOKEN is set — it conflicts with profiles.");
                say("  Unset it: unset SLACK_MCP_XOXP_TOKEN  (and remove from ~/.zshrc / ~/.bashrc)");
            } else {
                say(&format!("  Run: slack auth use -g {name}"));
            }
        }
        Some(path) => {
            let mut updates = vec![("SLACK_TOKEN", token)];
            if let Some(c) = cookie.filter(|c| !c.is_empty()) {
                updates.push(("SLACK_COOKIE", c));
            }
            pw::save_to_env_file(Path::new(&path), &updates);
            say(&format!("Saved token to {path}"));
            say("  SLACK_TOKEN will be picked up automatically in this directory tree.");
        }
    }
    Ok(0)
}

/// `token.slice(0, 10)`: ten UTF-16 units.
fn first_ten(token: &str) -> String {
    let units: Vec<u16> = token.encode_utf16().take(10).collect();
    String::from_utf16_lossy(&units)
}

/// The token pasted at "Paste your token: ", checked against its kind.
fn paste_token(rl: &mut Rl, prefix: &str) -> String {
    let token = ask(rl, "Paste your token: ");
    if token.is_empty() {
        warn("No token provided.");
        out::exit(1);
    }
    if !token.starts_with(prefix) {
        warn(&format!("Expected a {prefix} token, got: {}...", first_ten(&token)));
        out::exit(1);
    }
    token
}

// ─────────────────────────────── auth app ───────────────────────────────

const USER_SCOPES: &[&str] = &[
    "search:read", "channels:history", "groups:history", "im:history", "mpim:history", "channels:read", "groups:read", "im:read",
    "mpim:read", "users:read", "chat:write", "files:write",
];
const BOT_SCOPES: &[&str] = &[
    "channels:history", "groups:history", "im:history", "mpim:history", "channels:read", "groups:read", "im:read", "mpim:read",
    "users:read", "chat:write", "files:write",
];

fn manifest(bot: bool) -> String {
    let settings = json!({ "org_deploy_enabled": false, "socket_mode_enabled": false, "token_rotation_enabled": false });
    let v = if bot {
        json!({
            "display_information": { "name": "slack-hub" },
            "features": { "bot_user": { "display_name": "slack-hub", "always_online": false } },
            "oauth_config": { "scopes": { "bot": BOT_SCOPES } },
            "settings": settings,
        })
    } else {
        json!({
            "display_information": { "name": "slack-hub" },
            "oauth_config": { "scopes": { "user": USER_SCOPES } },
            "settings": settings,
        })
    };
    js::stringify_pretty(&v)
}

/// cmdAuthApp: the token kind (asked unless `--bot` says), then loginNewApp.
fn cmd_app(cfg: &Config, bot: Option<bool>) -> Result<i32, HandBack> {
    let mut rl = interface(cfg);
    let bot = match bot {
        Some(b) => b,
        None => {
            say("Which token type?");
            say("  1) User token (xoxp-)  -full access including search  [default]");
            say("  2) Bot token  (xoxb-)  -search and news unavailable");
            say("");
            ask(&mut rl, "Choice [1/2, Enter=1]: ") == "2"
        }
    };
    let code = login_new_app(cfg, &mut rl, bot)?;
    rl.close();
    Ok(code)
}

/// loginNewApp: the manifest and the steps, then the token pasted.
fn login_new_app(cfg: &Config, rl: &mut Rl, bot: bool) -> Result<i32, HandBack> {
    let (label, prefix) = if bot { ("Bot User OAuth Token (xoxb-...)", "xoxb-") } else { ("User OAuth Token (xoxp-...)", "xoxp-") };
    if bot {
        say("Note: bot tokens cannot use search:read (user-only scope).");
        say("      The news and search commands will not work with a bot token.");
        say("");
    }
    say("Step 1 -Create your Slack app:");
    say("  Open:  https://api.slack.com/apps");
    say("  Click \"Create New App\" -> \"From a manifest\" -> select your workspace");
    say("  Paste this manifest (JSON tab):");
    say("");
    say("-------------------------------------------------------------");
    say(&manifest(bot));
    say("-------------------------------------------------------------");
    say("");
    say("Step 2 -Install: \"Install App\" -> \"Install to Workspace\" -> Authorize");
    say("");
    say("Step 3 -Copy your token:");
    say(&format!("  OAuth & Permissions -> {label}"));
    say("");
    let token = paste_token(rl, prefix);
    save_token(cfg, rl, &token, None, None)
}

/// loginExisting: a token of an app there already is.
fn login_existing(cfg: &Config, rl: &mut Rl) -> Result<i32, HandBack> {
    say("Which token type does your app use?");
    say("");
    say("  1) User token (xoxp-)  -full access including search  [recommended]");
    say("  2) Bot token  (xoxb-)  -search and news unavailable");
    say("");
    let bot = ask(rl, "Choice [1/2]: ") == "2";
    let (prefix, section) = if bot { ("xoxb-", "Bot User OAuth Token") } else { ("xoxp-", "User OAuth Token") };
    say("");
    say("Find your token here:");
    say("  https://api.slack.com/apps");
    say("  -> Select your app -> OAuth & Permissions");
    say(&format!("  -> Copy the \"{section}\" (starts with {prefix})"));
    say("");
    let token = paste_token(rl, prefix);
    save_token(cfg, rl, &token, None, None)
}

/// cmdAuthToken on a terminal (`--token ""`): loginExisting.
pub fn token_wizard(cfg: &Config) -> Result<i32, HandBack> {
    let mut rl = interface(cfg);
    let code = login_existing(cfg, &mut rl)?;
    rl.close();
    Ok(code)
}

// ─────────────────────────────── auth login ───────────────────────────────

/// cmdAuthLogin's wizard, on a terminal with no token given.
pub fn wizard(cfg: &Config, o: &LoginOpts) -> Result<i32, HandBack> {
    for line in [
        "How would you like to authenticate with Slack?",
        "",
        "  1) Slack desktop app - import session token",
        "     Reads the xoxc- token directly from the installed app.",
        "     Token: all platforms  |  xoxd cookie: macOS, or Chrome/Firefox on Linux",
        "",
        "  2) Chrome browser - import workspaces",
        "     Reads xoxc- tokens from Chrome, grouped by account.",
        "     Token: all platforms  |  xoxd cookie: macOS only",
        "",
        "  3) Connect existing Slack app  [recommended if you have one]",
        "     Paste a token from an app you already created.",
        "",
        "  4) Create new Slack app - user token (xoxp-)",
        "     Guided setup with manifest. Full access including search.",
        "",
        "  5) Create new Slack app - bot token (xoxb-)",
        "     Bot is invited to channels. Search and news unavailable.",
        "",
    ] {
        say(line);
    }
    let mut rl = interface(cfg);
    let choice = ask(&mut rl, "Choice [1/2/3/4/5]: ");
    say("");
    let code = match choice.as_str() {
        "1" => finish(import_from_desktop(cfg, Some(&mut rl), o.yes, Browser::Auto, false))?,
        "2" => {
            rl.close();
            return cmd_login_chrome(cfg, None);
        }
        "3" => login_existing(cfg, &mut rl)?,
        "4" => login_new_app(cfg, &mut rl, false)?,
        "5" => login_new_app(cfg, &mut rl, true)?,
        _ => {
            warn(&format!("Invalid choice: \"{choice}\". Enter 1, 2, 3, 4, or 5."));
            return Ok(1);
        }
    };
    rl.close();
    Ok(code)
}

/// Which browser importFromDesktop may read a cookie from.
#[derive(Clone, Copy, PartialEq)]
enum Browser {
    Auto,
    All,
    Chrome,
    Firefox,
    None,
}

/// cmdAuthLogin with `--from-desktop`, `--from-chrome`, `--from-firefox` or
/// `--from-all` (after the profiles listed and the one-source check).
pub fn login_from(cfg: &Config, o: &LoginOpts) -> Result<i32, HandBack> {
    let tty = stdin_is_tty();
    let confirmation = "Reading browser profiles requires confirmation. Re-run interactively or pass --yes.";
    if o.from_chrome && !o.from_desktop {
        if !o.yes && !tty {
            fail(confirmation);
        }
        let mut rl = tty.then(|| interface(cfg));
        if !allow_browser_read(rl.as_mut(), o.yes) {
            say("Browser profile scan cancelled.");
            return Ok(0);
        }
        let sessions = chrome::extract_sessions(cfg).unwrap_or_else(stop);
        if sessions.is_empty() {
            fail("No Slack session token found in Chrome profiles.");
        }
        return Ok(save_imported(cfg, &sessions));
    }
    if o.from_all && !o.from_desktop {
        if !o.yes && !tty {
            fail(confirmation);
        }
        let mut rl = tty.then(|| interface(cfg));
        return match import_from_desktop(cfg, rl.as_mut(), o.yes, Browser::All, true) {
            Err(Stop::Thrown(m)) if m.starts_with(desktop::NOT_FOUND) => {
                if !allow_browser_read(rl.as_mut(), o.yes) {
                    say("Browser profile scan cancelled.");
                    return Ok(0);
                }
                let mut sessions = chrome::extract_sessions(cfg).unwrap_or_else(stop);
                if sessions.is_empty() {
                    fail("No Slack session token found in Chrome profiles.");
                }
                if sessions.iter().all(|s| s.cookie.is_none()) {
                    let ff = firefox::discover_cookies(cfg).unwrap_or_else(stop);
                    if ff.len() == 1 {
                        for s in &mut sessions {
                            s.cookie = Some(ff[0].cookie.clone());
                        }
                    }
                }
                Ok(save_imported(cfg, &sessions))
            }
            other => finish(other),
        };
    }
    let browser = if o.from_chrome {
        Browser::Chrome
    } else if o.from_firefox {
        Browser::Firefox
    } else if o.from_all {
        Browser::All
    } else {
        Browser::None
    };
    if browser != Browser::None && !o.yes && !tty {
        fail(confirmation);
    }
    let mut rl = tty.then(|| interface(cfg));
    finish(import_from_desktop(cfg, rl.as_mut(), o.yes, browser, true))
}

/// How importFromDesktop ended other than with a code.
enum Stop {
    /// What api.rs still leaves to the JavaScript (saveToken's auth.test).
    HandBack,
    /// An Error it threw, for the caller to catch or report.
    Thrown(String),
}

impl From<HandBack> for Stop {
    fn from(_: HandBack) -> Stop {
        Stop::HandBack
    }
}

fn finish(r: Result<i32, Stop>) -> Result<i32, HandBack> {
    match r {
        Ok(c) => Ok(c),
        Err(Stop::Thrown(m)) => fail(&m),
        Err(Stop::HandBack) => Err(HandBack),
    }
}

/// A reader's Error inside importFromDesktop.
fn thrown(f: Fault) -> Stop {
    match f {
        Fault::Throw(m) => Stop::Thrown(m),
    }
}

/// importFromDesktop: the desktop app's sessions; on Linux a cookie from a
/// browser when one lacks it (and reading is allowed); then saved.
fn import_from_desktop(cfg: &Config, mut rl: Option<&mut Rl>, yes: bool, browser: Browser, profile_only: bool) -> Result<i32, Stop> {
    warn("Scanning Slack desktop app...");
    let mut sessions = desktop::extract_sessions(cfg).map_err(thrown)?;
    if sessions.is_empty() {
        warn("No sessions found. Make sure Slack is installed and you have signed in at least once.");
        return Ok(1);
    }
    if PLATFORM == Platform::Linux
        && browser != Browser::None
        && sessions.iter().any(|s| s.cookie.is_none())
        && allow_browser_read(rl.as_deref_mut(), yes)
    {
        let mut found: Vec<(&str, String, String)> = Vec::new();
        if browser != Browser::Chrome {
            for c in firefox::discover_cookies(cfg).map_err(thrown)? {
                found.push(("Firefox", c.profile_name, c.cookie));
            }
        }
        if browser == Browser::Chrome || browser == Browser::All || (browser == Browser::Auto && found.is_empty()) {
            match chrome::discover_cookies(cfg) {
                Ok(d) => {
                    for c in d.candidates {
                        found.push(("Chrome", c.profile_name, c.cookie));
                    }
                }
                Err(Fault::Throw(m)) => warn(&m),
            }
        }
        if found.len() == 1 {
            for s in &mut sessions {
                if s.cookie.is_none() {
                    s.cookie = Some(found[0].2.clone());
                }
            }
            say(&format!("Found Slack session cookie in {} profile: {}", found[0].0, found[0].1));
        } else if found.len() > 1 {
            say("Multiple browser sessions found. Choose one later with slack auth chrome or slack auth firefox.");
        }
        if sessions.iter().any(|s| s.cookie.is_none()) {
            say("Desktop session needs an xoxd cookie on Linux. Run: slack auth chrome or slack auth firefox");
        }
    }
    // saveImportedSessions: one workspace, a readline and a cookie, from the
    // wizard: saved where the user says.
    if !profile_only && sessions.len() == 1 && sessions[0].cookie.is_some() {
        if let Some(rl) = rl {
            let s = &sessions[0];
            let label = s.team_label();
            say(&format!("Found workspace: {label} (+ xoxd cookie)"));
            let code = save_token(cfg, rl, &s.token, Some(&slugify(label)), s.cookie.as_deref())?;
            say("");
            say("Note: desktop app tokens (xoxc-) are internal Slack tokens.");
            say("If API calls fail, replace with an xoxp- token: slack auth login");
            return Ok(code);
        }
    }
    Ok(save_imported(cfg, &sessions))
}

/// saveImportedSessions' other path: every session added to profiles.json.
fn save_imported(cfg: &Config, sessions: &[Session]) -> i32 {
    for s in sessions {
        let label = s.team_label();
        let name = slugify(label);
        let mut p = Map::new();
        p.insert("token".into(), json!(s.token));
        p.insert("team".into(), json!(label));
        p.insert("teamId".into(), json!(s.team_id));
        p.insert("url".into(), json!(s.url.clone().unwrap_or_default()));
        p.insert("user".into(), json!(""));
        let cookie = s.cookie.as_deref().filter(|c| !c.is_empty());
        if let Some(c) = cookie {
            p.insert("cookie".into(), json!(c));
        }
        add_profile(cfg, &name, p);
        say(&format!("Added workspace \"{name}\": {label}{}", if cookie.is_some() { " + xoxd cookie" } else { "" }));
    }
    say("");
    if sessions.len() == 1 {
        say(&format!("Run: slack auth use -g {}", slugify(sessions[0].team_label())));
    } else {
        say("Run: slack auth ls   then: slack auth use -g <name>");
    }
    say("");
    say("Note: desktop app tokens (xoxc-) are internal Slack tokens.");
    say("If API calls fail, replace with an xoxp- user token by re-running: slack auth login");
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifests_are_json_stringify() {
        assert!(manifest(false).starts_with("{\n  \"display_information\": {\n    \"name\": \"slack-hub\"\n  },\n  \"oauth_config\": {\n    \"scopes\": {\n      \"user\": [\n        \"search:read\","));
        assert!(manifest(true).contains("\"features\": {\n    \"bot_user\": {\n      \"display_name\": \"slack-hub\",\n      \"always_online\": false\n    }\n  },"));
    }

    #[test]
    fn choices() {
        assert_eq!(choice_index("2", 3), Some(1));
        assert_eq!(choice_index(" 3x", 3), Some(2));
        assert_eq!(choice_index("0", 3), None);
        assert_eq!(choice_index("4", 3), None);
        assert_eq!(choice_index("", 3), None);
        assert_eq!(first_ten("xoxp-😀😀😀😀"), "xoxp-😀😀\u{FFFD}");
    }
}
