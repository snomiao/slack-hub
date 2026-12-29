//! What ts/cli.ts main() does before a command handler runs, and so which
//! token a command acts with or whether it is refused:
//!
//! 1. `prelude` — loadDotenvFiles (after the .env files bun loads itself),
//!    then `slack @<who> …` (splitWho / applyIdentity: its errors exit 2, a
//!    settings.yml that cannot be read exits 1). It runs before yargs parses
//!    anything, so it takes the raw arguments and returns the rest.
//! 2. `run` — the global yargs middleware, given the parsed argv: `@bot` turns
//!    on --as-bot where the command has it, `@user` refuses --as-bot; then,
//!    except for the commands that need no token (none given, auth, login,
//!    agent, sent, relay): resolveToken, resolveBotToken, botIntentRefusal,
//!    listIdentities and userSessionRefusal.
//!
//! Either step returns a `Stop` — the exit the TypeScript makes, with its
//! exact message, or a hand-back — or what the handler needs (`Ready`).
//!
//! main.rs runs them for every command line, in ts/cli.ts' order: `prelude`,
//! yargs.rs' parse of `Prelude::rest`, `run` with the argv yargs gives the
//! middleware (`yargs::Pending::argv`), yargs' validation, the handler (a
//! `Native::Handler` gets the `Ready`).
//!
//! The middleware's "No profiles configured" branch (an interactive login)
//! cannot be reached: nothing it calls throws a message starting so. Should it
//! ever be, the invocation is handed back.

use crate::bot_intent::{self, Flags, Intent};
use crate::config::{Config, HandBack};
use crate::identity::{self, Identity, Kind, SessionCheck};
use crate::settings::{self, Fail, Settings};
use crate::{js, out, readonly};
use serde_json::Value;

/// Why a command does not reach its handler.
#[derive(Debug, PartialEq)]
pub enum Stop {
    /// Only the JavaScript can answer: hand the invocation back unchanged.
    HandBack,
    /// `console.error(message); process.exit(code)`.
    Exit { code: i32, message: String },
}

impl Stop {
    /// Make the exit (or hand back).
    pub fn finish(self) -> ! {
        match self {
            Stop::HandBack => out::hand_back(),
            Stop::Exit { code, message } => {
                out::err(&message);
                out::exit(code)
            }
        }
    }
}

impl From<HandBack> for Stop {
    fn from(_: HandBack) -> Stop {
        Stop::HandBack
    }
}

/// A thrown Error, as main()'s catch and the yargs fail handler print it: exit 1.
impl From<Fail> for Stop {
    fn from(f: Fail) -> Stop {
        match f {
            Fail::HandBack => Stop::HandBack,
            Fail::Error(message) => Stop::Exit { code: 1, message },
        }
    }
}

/// The process after main()'s first steps.
pub struct Prelude {
    pub cfg: Config,
    /// `@who`, when given.
    pub who: Option<String>,
    pub kind: Option<Kind>,
    /// The arguments yargs parses: everything after `@who` (`ask`'s
    /// `--choices` taken out).
    pub rest: Vec<String>,
    /// Everything after `@who`, as given: what `--async` queues.
    pub who_rest: Vec<String>,
    /// `ask --choices "A|B"`: the choices the flags named.
    pub ask_choices: Vec<String>,
}

/// ts/cli.ts ASK_EXIT_ERROR.
const ASK_EXIT_ERROR: i32 = 3;

/// ts/ask.ts askPositionalFlags: `--choices=A|B` / `--choices A|B`
/// (repeatable, split on `|`) taken out of the arguments after `ask`, and
/// `--question` / `--target` refused: all three name positionals, which
/// yargs would let silently win. `Ok((choices, rest))`, or the error.
pub fn ask_positional_flags(args: &[String]) -> Result<(Vec<String>, Vec<String>), String> {
    let mut raw: Vec<String> = Vec::new();
    let mut rest: Vec<String> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if a == "--" {
            rest.extend_from_slice(&args[i..]);
            break;
        }
        let flag = ["choices", "question", "target"].into_iter().find_map(|n| {
            let bare = format!("--{n}");
            if *a == bare {
                Some((n, None))
            } else {
                a.strip_prefix(&format!("{bare}=")).map(|v| (n, Some(v.to_string())))
            }
        });
        let Some((name, given)) = flag else {
            rest.push(a.clone());
            i += 1;
            continue;
        };
        if name != "choices" {
            return Err(format!("--{name} is not a flag: the {name} is positional — slack ask <target> \"<question>\" [choice…]"));
        }
        let inline = given.is_some();
        let val = match given {
            Some(v) => Some(v),
            None => {
                i += 1;
                args.get(i).cloned()
            }
        };
        match val {
            Some(v) if inline || !v.starts_with("--") => raw.push(v),
            _ => return Err("--choices needs a value, e.g. --choices \"Yes|No\" (or pass the choices as arguments after the question)".into()),
        }
        i += 1;
    }
    let choices = raw.iter().flat_map(|v| v.split('|')).map(js::trim).filter(|c| !c.is_empty()).map(str::to_string).collect();
    Ok((choices, rest))
}

/// ts/cli.ts main() up to yargs: the dotenv files, then `@who`.
pub fn prelude(args: &[String]) -> Result<Prelude, Stop> {
    let mut cfg = Config::load()?;
    // enableReadCache() is always on here (rs/src/api.rs); the exit line of
    // SLACK_HUB_TIMING=1 counts from now on, @who's errors included.
    crate::out::set_timing(crate::attribution::hub_env(&cfg, "TIMING") == Some("1"));
    let (who, rest) = identity::split_who(args);
    let who_rest = rest.to_vec();
    let mut rest = who_rest.clone();
    // `ask --choices "A|B"`: taken out before yargs, and before `@who` is
    // applied.
    let mut ask_choices = Vec::new();
    if let Some(at) = who_rest.iter().position(|a| !a.starts_with('-')).filter(|&at| who_rest[at] == "ask") {
        match ask_positional_flags(&who_rest[at + 1..]) {
            Err(e) => return Err(Stop::Exit { code: ASK_EXIT_ERROR, message: format!("Error: {e}") }),
            Ok((choices, after)) => {
                rest = who_rest[..=at].to_vec();
                rest.extend(after);
                ask_choices = choices;
            }
        }
    }
    let mut kind = None;
    if let Some(w) = &who {
        let ids = identity::list_identities(&cfg)?;
        match identity::apply_identity(&mut cfg, w, &ids)? {
            Ok(k) => kind = Some(k),
            Err(e) => return Err(Stop::Exit { code: 2, message: format!("Error: {e}") }),
        }
    }
    Ok(Prelude { cfg, who, kind, rest, who_rest, ask_choices })
}

/// What a command handler gets.
// Not every handler served today reads every field.
#[allow(dead_code)]
pub struct Ready {
    pub cfg: Config,
    pub who: Option<String>,
    pub kind: Option<Kind>,
    /// `argv.workspace`.
    pub workspace: Option<String>,
    /// resolveToken(argv.workspace); `None` for the commands that need none.
    pub token: Option<String>,
    /// resolveBotToken().
    pub bot_token: Option<String>,
    /// resolveCookie(argv.workspace).
    pub cookie: Option<String>,
    /// listIdentities(), as the middleware read it (`None` where it did not).
    pub identities: Option<Vec<(String, Identity)>>,
    /// `ask --choices`: added to the positional choices.
    pub ask_choices: Vec<String>,
}

#[allow(dead_code)]
impl Ready {
    /// The handler's `tok(argv)` (ts/cli.ts main()): the user token resolved
    /// again, its source named for an auth failure, and the once-per-run
    /// note when an environment token wins over profiles.json. Called where
    /// the TypeScript handler calls it; the token is `self.token`.
    pub fn tok(&self) {
        self.cfg.prepare_cli_token(self.workspace.as_deref());
    }

    /// readSettings(findScope()): the nearest scope's settings, read when a
    /// handler asks (the middleware does not read them).
    pub fn settings(&self) -> Result<Settings, Stop> {
        Ok(settings::read_settings(&settings::find_scope(&self.cfg)?)?)
    }
}

/// `String(v)` for what `argv._` holds.
fn word(v: &Value) -> Result<String, Stop> {
    match v {
        Value::String(s) => Ok(s.clone()),
        Value::Number(n) => Ok(n.as_f64().map(js::num_to_string).ok_or(Stop::HandBack)?),
        _ => Err(Stop::HandBack),
    }
}

/// The commands the middleware lets through without a token.
const NO_TOKEN: &[&str] = &["", "auth", "login", "agent", "sent", "relay", "jobs", "_post-worker", "upgrade"];

/// ts/cli.ts main()'s global middleware. `argv` is the yargs argv (`_`, `$0`,
/// every option under each of its names): `@bot` sets `as-bot`/`asBot` on it,
/// as the TypeScript does, where the command has --as-bot. The command path is
/// `argv._` as typed, aliases unfolded: what the TypeScript looks at.
pub fn run(pre: Prelude, argv: &mut Value) -> Result<Ready, Stop> {
    let Prelude { cfg, who, kind, ask_choices, .. } = pre;
    let obj = argv.as_object_mut().ok_or(Stop::HandBack)?;
    let path = obj.get("_").and_then(Value::as_array).map(|a| a.iter().map(word).collect::<Result<Vec<_>, _>>()).transpose()?.unwrap_or_default();
    let cmd = path.first().cloned().unwrap_or_default();
    if kind == Some(Kind::Bot) && obj.contains_key("as-bot") {
        obj.insert("as-bot".into(), Value::Bool(true));
        obj.insert("asBot".into(), Value::Bool(true));
    }
    let is_true = |k: &str| obj.get(k) == Some(&Value::Bool(true));
    if kind == Some(Kind::User) && is_true("as-bot") {
        let w = who.as_deref().unwrap_or_default();
        return Err(Stop::Exit { code: 2, message: format!("Error: @{w} is a user identity, but --as-bot was given") });
    }
    let workspace = match obj.get("workspace") {
        None => None,
        Some(Value::String(w)) => Some(w.clone()),
        Some(_) => return Err(Stop::HandBack),
    };
    let flags = Flags { ls: is_true("ls"), pending: is_true("pending"), push: is_true("push"), as_bot: is_true("as-bot"), has_as_bot: obj.contains_key("as-bot") };
    let as_user = is_true("as-user");
    // A read-only workspace (profiles.json "readonly": true, readonly.rs):
    // from here on every Web API write is refused, whatever the command; a
    // known write command is refused now, before any API call.
    if let Some(name) = cfg.readonly_profile_for(workspace.as_deref())? {
        readonly::arm(&name);
        if readonly::refuses_command(&path, &flags, is_true("eyes"), is_true("fix")) {
            return Err(Stop::Exit { code: 1, message: readonly::message(&name, &readonly::command_label(&path)) });
        }
    }
    let cookie = cfg.resolve_cookie(workspace.as_deref());
    let bot = cfg.resolve_bot_token();
    if NO_TOKEN.contains(&cmd.as_str()) {
        return Ok(Ready { cfg, who, kind, workspace, token: None, bot_token: bot, cookie, identities: None, ask_choices });
    }
    // A throw here reaches yargs' fail handler: the message, exit 1.
    let active = match cfg.resolve_token(workspace.as_deref())? {
        Ok(t) => t,
        Err(m) if m.starts_with("No profiles configured") => return Err(Stop::HandBack),
        Err(message) => return Err(Stop::Exit { code: 1, message }),
    };
    let source = bot.as_deref().map(|b| cfg.bot_token_source(b));
    let globals = cfg.global_dotenvs();
    let intent = Intent {
        bot_token_source: source.as_deref(),
        global_paths: &globals,
        slack_token_set: cfg.env.truthy("SLACK_TOKEN").is_some(),
        active_token_is_bot: bot.as_deref() == Some(active.as_str()),
    };
    if let Some(message) = bot_intent::refusal(&path, &flags, &intent) {
        return Err(Stop::Exit { code: 2, message });
    }
    let ids = identity::list_identities(&cfg)?;
    let mut names: Vec<String> = ids.iter().map(|(n, _)| n.clone()).collect();
    names.sort_unstable();
    let mut users: Vec<String> = ids.iter().filter(|(_, id)| id.kind == Kind::User).map(|(n, _)| n.clone()).collect();
    users.sort_unstable();
    let check = SessionCheck {
        is_write: bot_intent::is_write_command(&path) && !bot_intent::is_read_mode(&path, &flags),
        who: who.as_deref(),
        as_bot: flags.as_bot,
        as_user,
        active_is_bot: active.starts_with("xoxb-"),
        agent: identity::in_agent(&cfg),
        identities: names,
        user_identities: users,
        cmd: path.iter().take(2).cloned().collect::<Vec<_>>().join(" "),
    };
    if let Some(message) = identity::user_session_refusal(&check) {
        return Err(Stop::Exit { code: 2, message });
    }
    Ok(Ready { cfg, who, kind, workspace, token: Some(active), bot_token: bot, cookie, identities: Some(ids), ask_choices })
}

/// For a handler written before yargs.rs (main.rs' `Native::Legacy`), which
/// parses its arguments itself: main()'s steps before it, with the argv its
/// parse gives (`_` and, when given, `workspace`). Exits or hands back
/// itself. A handler in main.rs' NATIVE table as `Native::Handler` is given
/// its `Ready` instead.
#[allow(dead_code)]
pub fn ready(args: &[String], path: &[&str], workspace: Option<&str>) -> Ready {
    let go = || -> Result<Ready, Stop> {
        let pre = prelude(args)?;
        let mut argv = serde_json::json!({ "_": path });
        if let Some(w) = workspace {
            argv["workspace"] = Value::String(w.to_string());
            argv["w"] = Value::String(w.to_string());
        }
        run(pre, &mut argv)
    };
    go().unwrap_or_else(|s| s.finish())
}
