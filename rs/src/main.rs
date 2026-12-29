//! slack-hub's `slack` command.
//!
//! Installed from npm, this binary is the command users run. Every command
//! line goes through the steps ts/cli.ts main() takes, in its order:
//!
//! 1. `middleware::prelude`: the dotenv files, then `slack @<who> …` (its
//!    errors exit 2 before anything is parsed);
//! 2. `yargs::parse`: the command line read as yargs reads it, driven by the
//!    command table generated from ts/cli.ts; `--help`, `--version` and
//!    "Not enough non-option arguments" stop here;
//! 3. `middleware::run`: the global middleware (token, refusals), with the
//!    argv yargs gives it;
//! 4. `Pending::validate`: the rest of yargs' usage errors;
//! 5. the command's handler, from [`NATIVE`].
//!
//! Before all of them, as ts/cli.ts main() starts: the update check
//! (`update_check::start`; its notice is printed by `out::exit`), and
//! `slack upgrade`, answered at once (`upgrade_args`).
//!
//! The parity suites (tests/parity.test.ts, tests/parity/) hold every command
//! to the TypeScript in ts/, which stays in the repository as the reference.
//! See https://github.com/snomiao/rustify/blob/main/docs/porting.md.
//!
//! # Adding a command
//!
//! Write its handler as a [`Handler`]: `pub fn run(ready: &Ready, argv: &Argv) -> !`.
//! `argv` holds every option under all its names, as yargs gives it to the
//! TypeScript's handler (`argv.str("target")`, `argv.get("limit")`, and the
//! helpers in cli.rs: `cli::count`, `cli::workspace`, `cli::boolean`);
//! `ready` is what main() has by then: the config with any `@who` applied
//! (`ready.cfg`), the token the middleware resolved (`ready.token`, `None`
//! for the commands that need none), `ready.cookie`, `ready.bot_token`,
//! `ready.who`/`ready.kind`. It exits with `out::exit` and fails like a thrown
//! error with `cli::fail`. Then add one line to [`NATIVE`] under the
//! command's level key (`"channel ls"`, `"auth login $0"`; see
//! rs/src/cli_table.rs), and parity cases.

mod agent;
mod alias;
mod api;
mod ask;
mod attribution;
mod auth;
mod auth_import;
mod browser;
mod bot_intent;
mod cache;
mod channel;
mod channel_write;
mod cli;
mod cli_table;
mod config;
mod conversations;
mod delete;
mod doctor;
mod dotenv;
mod drafts;
mod dump;
mod edit;
mod escapes;
mod files;
mod gate;
mod gitleaks;
mod guards;
mod icase;
mod identity;
mod inbox;
mod jobs;
mod js;
mod js_date;
mod jsgrep;
mod jsre;
mod lists;
mod locales;
mod mentions;
mod middleware;
mod msgfmt;
mod newlines;
mod news;
mod netenv;
mod nodepath;
mod out;
mod outbox;
mod package;
mod pinlog;
// bun's answers about time zones, recorded by rs/*.gen.mjs from bun on each
// platform: on macOS bun uses Apple's ICU, which names and knows zones its
// own way, so the *_macos.rs tables are its; everywhere else bun's own ICU's.
// A build carries its platform's; `cargo test` checks both.
#[cfg(any(test, not(target_os = "macos")))]
mod postat_zones;
#[cfg(any(test, target_os = "macos"))]
mod postat_zones_macos;
mod profiles_write;
mod project_env;
mod quiet;
#[cfg(any(test, not(target_os = "macos")))]
mod quiet_zones;
#[cfg(any(test, target_os = "macos"))]
mod quiet_zones_macos;
mod react;
mod read;
mod readback;
mod readline;
mod readonly;
mod realtime;
mod relay;
mod redact;
mod relay_init;
mod reply;
mod resolve;
mod schedule;
mod scope;
mod search;
mod send;
mod sent;
mod sentlog;
mod session;
mod settings;
mod stream;
mod tail;
mod target;
mod thread;
mod todo;
mod todos;
mod tz;
#[cfg(any(test, not(target_os = "macos")))]
mod tznames;
#[cfg(any(test, target_os = "macos"))]
mod tznames_macos;
mod unicode;
// The update check and `slack upgrade` (README "Updates"), as copied: `poll`,
// for a daemon, is not used here.
#[allow(dead_code)]
mod update_check;
mod urlguard;
mod user;
// ICU's map from a Windows time zone to an IANA one (rs/winzones.gen.mjs).
#[cfg(any(test, windows))]
mod winzones;
mod ws;
mod writers;
#[cfg(test)]
mod write_text;
mod yaml;
mod yargs;

use middleware::{Prelude, Ready};
use serde_json::Value;
use yargs::{Argv, Fail, Help, Outcome, Pending, Text, Validated};

/// A ported command handler: see "Adding a command" above.
pub type Handler = fn(&Ready, &Argv) -> !;

/// The commands answered here, by yargs level key: the handler keys from the
/// top (`"channel ls"`; a `$0` default command is `"auth login $0"`, or its
/// first alias, `"todos ls"`). Every command yargs.rs can parse to has one
/// (`every_command_has_a_handler`).
const NATIVE: &[(&str, Handler)] = &[
    ("search", search::run),
    ("news", news::run),
    ("read", read::run),
    ("send", send::run),
    ("reply", reply::run),
    ("edit", edit::edit),
    ("tick", edit::tick),
    ("delete", delete::run),
    ("react", react::run),
    ("schedule send", schedule::send),
    ("schedule ls", schedule::ls),
    ("schedule rm", schedule::rm),
    ("doctor", doctor::run),
    ("thread", thread::run),
    ("dump", dump::run),
    ("channel ls", channel::ls),
    ("channel get", channel::get),
    ("channel invite", channel_write::invite),
    ("channel create", channel_write::create),
    ("channel rename", channel_write::rename),
    ("files ls", files::ls),
    ("download", files::download),
    ("upload", files::upload),
    ("user ls", user::ls),
    ("user get", user::get),
    ("ask", ask::run),
    ("poll", ask::poll::run),
    ("auth $0", auth::help),
    ("auth token", auth::token),
    ("auth env", auth::env),
    ("auth tokens", auth::tokens),
    ("auth save", auth::save),
    ("auth ls", auth::ls),
    ("auth use", auth::use_),
    ("auth readonly", auth::readonly),
    ("auth logout", auth::logout),
    ("auth login $0", auth::login),
    ("auth login chrome", auth_import::login_chrome),
    ("auth login firefox", auth_import::login_firefox),
    ("auth app", auth_import::app),
    ("auth cookie", auth_import::cookie),
    ("auth firefox", auth_import::firefox),
    ("login", auth::login),
    ("relay init", relay_init::init),
    ("relay health", relay_init::health),
    ("init", alias::init),
    ("alias ls", alias::ls),
    ("alias set", alias::set),
    ("alias unset", alias::unset),
    ("alias who", alias::who),
    ("alias import", alias::import),
    ("inbox ls", inbox::ls),
    ("inbox nudge", inbox::nudge),
    ("inbox listen", inbox::listen),
    ("done", inbox::done),
    ("todos ls", todos::ls),
    ("todos add", todos::add),
    ("todos done", todos::done),
    ("todos edit", todos::edit),
    ("todos rm", todos::rm),
    ("drafts ls", drafts::ls),
    ("drafts new", drafts::new),
    ("drafts get", drafts::get),
    ("drafts edit", drafts::edit),
    ("drafts delete", drafts::delete),
    ("lists $0", lists::read),
    ("lists create", lists::create),
    ("lists add", lists::add),
    ("lists set", lists::set),
    ("lists share", lists::share),
    ("outbox add", outbox::add),
    ("outbox ls", outbox::ls),
    ("outbox flush", outbox::flush),
    ("sent", sent::run),
    ("jobs", jobs::jobs),
    ("_post-worker", jobs::worker),
    ("pinlog new", pinlog::new),
    ("pinlog set", pinlog::set),
    ("pinlog note", pinlog::note),
    ("pinlog get", pinlog::get),
    ("pinlog ls", pinlog::ls),
    ("pinlog pin", pinlog::pin),
    ("todo ls", todo::ls),
    ("todo set", todo::set),
    ("todo flag", todo::flag),
    ("todo doctor", todo::doctor),
    ("mytodo ls", todo::mytodo_ls),
    ("agent status", agent::status),
    ("agent run", agent::run),
    ("tail", tail::run),
    ("stream", stream::run),
    ("watch", stream::watch),
    ("upgrade", upgrade),
];

/// The update check (README "Updates", rs/src/update_check.rs) at level
/// `auto`: a newer version is installed in the background, into a global
/// install the user can write to. ts/cli.ts main() passes the same.
fn updates_config() -> update_check::Config<'static> {
    update_check::Config {
        tool: "slack-hub",
        package: "slack-hub",
        current: env!("CARGO_PKG_VERSION"),
        root: package::package_root(),
        level: update_check::Level::Auto,
        interval: update_check::DAY,
    }
}

/// What `update_check::start` keeps to say once the command is done.
static UPDATES: std::sync::Mutex<Option<update_check::Updates>> = std::sync::Mutex::new(None);

/// The update notice `update_check::start` kept, if any, on stderr: once,
/// when a natively answered command ends (`out::exit`). ts/cli.ts prints it
/// at exit too.
pub fn finish_updates() {
    let updates = UPDATES.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
    if let Some(updates) = updates {
        updates.finish();
    }
}

/// The arguments as ts/cli.ts gets them: bun drops a `--` that comes right
/// after the script.
fn as_typed(args: &[String]) -> &[String] {
    if args.first().is_some_and(|a| a == "--") { &args[1..] } else { args }
}

/// `slack upgrade [--check] [--to <version>]`: the arguments after `upgrade`,
/// when the command line has this shape (each option at most once), which
/// main() answers before anything reads the dotenv files or parses. Any other
/// `upgrade` command line (`--help`, an unknown option, `-w x`) goes the usual
/// way: yargs' help and usage errors from the table.
fn upgrade_args(args: &[String]) -> Option<&[String]> {
    let (first, rest) = args.split_first()?;
    if first != "upgrade" {
        return None;
    }
    let (mut check, mut to) = (false, false);
    let mut i = 0;
    while i < rest.len() {
        let a = rest[i].as_str();
        if a == "--check" && !check {
            check = true;
        } else if a == "--to" && !to && rest.get(i + 1).is_some_and(|v| !v.is_empty() && !v.starts_with('-')) {
            to = true;
            i += 1;
        } else if a.strip_prefix("--to=").is_some_and(|v| !v.is_empty()) && !to {
            to = true;
        } else {
            return None;
        }
        i += 1;
    }
    Some(rest)
}

fn main() {
    out::start_clock();
    package::remember_exe();
    // What steers an update is the user's environment, not a .env file's.
    // The .env files' values are kept in `config::Env`, never in the
    // process's own environment; what they add is marked for the processes
    // started with them (`Config::child_vars`).
    update_check::remember_environment();
    // An argument that is not Unicode reaches the script with U+FFFD in place
    // of what cannot be read, as bun decodes it.
    let args: Vec<String> = std::env::args_os().skip(1).map(|a| a.to_string_lossy().into_owned()).collect();
    let updates = updates_config();
    // At most once a day a check in the background, before anything is
    // answered. Not for `upgrade`, which checks the registry itself and must
    // not race a background install (ts/cli.ts skips it too).
    if !update_check::is_upgrade(&args) {
        let kept = update_check::start(&updates);
        *UPDATES.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(kept);
    }
    let args = as_typed(&args);
    if let Some(rest) = upgrade_args(args) {
        std::process::exit(update_check::upgrade(&updates, rest))
    }
    // The bare version command diagnoses this executable independently of
    // workspace configuration.
    if args == ["--version"] {
        out::out(&version());
        out::exit(0)
    }
    // main() up to yargs: the dotenv files, `ask --choices`, then `@who`.
    let pre = middleware::prelude(args).unwrap_or_else(|stop| stop.finish());
    // `--async` (any command): queued for the worker, before yargs.
    match jobs::async_command_args(&pre.who_rest) {
        Err(message) => cli::fail(&message),
        Ok(q) if q.enabled => {
            // A write on a read-only workspace is refused now, not queued to fail later.
            let raw = readonly::raw_command(&q.args);
            if let Some(name) = pre.cfg.readonly_profile_for(raw.workspace.as_deref()) {
                if readonly::refuses_command(&raw.path, &raw.flags, raw.eyes, raw.fix) {
                    cli::fail(&readonly::message(&name, &format!("{} --async", raw.path.first().map_or("", String::as_str))));
                }
            }
            jobs::queue(&pre.cfg, pre.who.as_deref(), q)
        }
        Ok(_) => {}
    }
    // yargs' own text, in the language and at the width yargs writes it.
    let text = Text::from_env(|k| pre.cfg.env.get(k).map(str::to_string));
    match yargs::parse(&pre.rest) {
        Outcome::Help(Help::Page(page)) => {
            out::out(&text.help(page));
            out::exit(0)
        }
        Outcome::Help(Help::Crash) => {
            out::err(yargs::HELP_CRASH);
            out::exit(1)
        }
        Outcome::Version => {
            out::out(&version());
            out::exit(0)
        }
        Outcome::Fail(fail) => usage_error(fail, text),
        Outcome::Pending(pending) => dispatch(pre, *pending, text),
    }
}

/// The handler NATIVE has for the yargs level key `path`.
fn handler(path: &str) -> Option<Handler> {
    NATIVE.iter().find(|(p, _)| *p == path).map(|(_, h)| *h)
}

/// Whether the level `path` is a command that only has subcommands: ts/cli.ts
/// gives it a builder and no handler.
fn is_group(path: &str) -> bool {
    cli_table::LEVELS.iter().any(|l| l.key == path && !l.commands.is_empty())
}

/// `slack upgrade` where yargs reads the command line (`-w x`, an option
/// given twice): ts/cli.ts's handler, the last of each option.
fn upgrade(_: &Ready, argv: &Argv) -> ! {
    let last = |key: &str| match argv.get(key) {
        Some(Value::Array(items)) => items.last().cloned(),
        v => v.cloned(),
    };
    let mut args = Vec::new();
    if last("check") == Some(Value::Bool(true)) {
        args.push("--check".to_string());
    }
    if let Some(to) = last("to") {
        args.extend(["--to".to_string(), js::to_string(Some(&to))]);
    }
    out::exit(update_check::upgrade(&updates_config(), &args))
}

/// The global middleware, yargs' validation, then the handler.
fn dispatch(pre: Prelude, pending: Pending, text: Text) -> ! {
    let before = pending.argv();
    let path = pending.path();
    let handler = handler(path);
    // yargs validates after the middleware; it reads nothing the middleware
    // changes, so it can be worked out first (and printed after).
    let validated = pending.validate();
    let mut argv = Value::Object(before.0.clone());
    let ready = middleware::run(pre, &mut argv).unwrap_or_else(|stop| stop.finish());
    match validated {
        Validated::Crash(message) => {
            out::err(message);
            out::exit(1)
        }
        Validated::Fail(fail) => usage_error(fail, text),
        Validated::Nothing => out::exit(0),
        Validated::Run(mut run) => {
            // What the middleware set (`@bot`: --as-bot) the handler sees too.
            if let Value::Object(after) = argv {
                for (k, v) in after {
                    if before.get(&k) != Some(&v) {
                        run.argv.0.insert(k, v);
                    }
                }
            }
            match handler {
                Some(handler) => handler(&ready, &run.argv),
                // A command that only groups others (`slack agent -- x`):
                // yargs runs no handler, and the command ends with exit 0.
                None if is_group(path) => out::exit(0),
                // Every other command is in NATIVE (see the test).
                None => {
                    out::err(&format!("slack: internal error: no handler for `{path}`"));
                    out::exit(1)
                }
            }
        }
    }
}

/// ts/cli.ts's `.fail()`: the message, an empty line, the help; exit 1.
/// Where yargs throws building the help, main()'s catch prints its message.
fn usage_error(fail: Fail, text: Text) -> ! {
    match &fail.message {
        Some(m) => out::err(&text.message(m)),
        None => out::err_null(),
    }
    out::err("");
    match fail.help {
        Help::Page(page) => out::err(&text.help(page)),
        Help::Crash => out::err(yargs::HELP_CRASH),
    }
    out::exit(1)
}

/// `--version`: the version in the package.json of the npm package this
/// binary was installed with (yargs prints its package's), else the
/// binary's own (relay::version), and where it came from.
fn version() -> String {
    let source = match package::package_root() {
        None => "dev".to_string(),
        Some(root) if root.join(".git").exists() => git_revision(&root).map_or_else(|| "dev".into(), |sha| format!("git {sha}")),
        Some(_) => "release".to_string(),
    };
    format!("{} (rust, {source})", relay::version())
}

fn git_revision(root: &std::path::Path) -> Option<String> {
    let output = std::process::Command::new("git")
        .args(["rev-parse", "--short=12", "HEAD"])
        .current_dir(root)
        .output()
        .ok()?;
    let text = std::str::from_utf8(&output.stdout).ok()?.trim();
    (output.status.success() && !text.is_empty() && text.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| text.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every command yargs.rs can hand to `dispatch` is answered here: a
    /// command of its own has a NATIVE handler, a command that only groups
    /// others has none (yargs runs nothing for it), and NATIVE names no level
    /// the table lacks.
    #[test]
    fn every_command_has_a_handler() {
        for level in cli_table::LEVELS {
            let group = !level.commands.is_empty();
            assert_eq!(handler(level.key).is_some(), !group, "level `{}`", level.key);
            assert_eq!(is_group(level.key), group, "level `{}`", level.key);
        }
        for (path, _) in NATIVE {
            assert!(cli_table::LEVELS.iter().any(|l| l.key == *path), "NATIVE `{path}` is not in the table");
        }
    }

    /// Commands that write to Slack: on a read-only workspace each is refused
    /// by name before any API call (readonly.rs `refuses_command`).
    const SLACK_WRITES: &[&str] = &[
        "send", "reply", "edit", "tick", "delete", "react", "upload", "ask", "poll",
        "schedule send", "schedule rm",
        "channel invite", "channel create", "channel rename",
        "todos add", "todos done", "todos edit", "todos rm",
        "drafts new", "drafts edit", "drafts delete",
        "lists create", "lists add", "lists set", "lists share",
        "outbox flush",
        "pinlog new", "pinlog set", "pinlog note", "pinlog pin",
        "todo set", "todo flag",
        "agent status", "agent run",
    ];

    /// Commands that only read Slack, or write nothing but this machine's
    /// files (profiles.json, the outbox, aliases, …). `inbox nudge` and
    /// `todo doctor` write only with `--eyes` / `--fix` (below); `_post-worker`
    /// runs each queued job as a process of its own, which is checked again.
    const NO_SLACK_WRITE: &[&str] = &[
        "search", "news", "read", "doctor", "thread", "dump", "channel ls", "channel get",
        "files ls", "download", "user ls", "user get", "schedule ls",
        "auth $0", "auth token", "auth env", "auth tokens", "auth save", "auth ls", "auth use", "auth readonly", "auth logout",
        "auth login $0", "auth login chrome", "auth login firefox", "auth app", "auth cookie", "auth firefox", "login",
        "relay init", "relay health", "init",
        "alias ls", "alias set", "alias unset", "alias who", "alias import",
        "inbox ls", "inbox nudge", "inbox listen", "done",
        "todos ls", "drafts ls", "drafts get", "lists $0",
        "outbox add", "outbox ls", "sent", "jobs", "_post-worker",
        "pinlog get", "pinlog ls", "todo ls", "todo doctor", "mytodo ls",
        "tail", "stream", "watch", "upgrade",
    ];

    /// A level key as `argv._` spells the command (`"auth $0"` is `auth`).
    fn command_path(key: &str) -> Vec<String> {
        key.split(' ').filter(|w| *w != "$0").map(str::to_string).collect()
    }

    /// Every command this binary answers is classified, and on a read-only
    /// workspace exactly the Slack writes among them are refused before any
    /// API call. A new command fails here until someone says which it is;
    /// the HTTP layer refuses an unlisted method regardless
    /// (api.rs `a_readonly_workspace_sends_only_reads`).
    #[test]
    fn a_readonly_workspace_refuses_every_write_command() {
        let none = bot_intent::Flags { ls: false, pending: false, push: false, as_bot: false, has_as_bot: false };
        for (key, _) in NATIVE {
            let write = SLACK_WRITES.contains(key);
            assert!(write != NO_SLACK_WRITE.contains(key), "NATIVE `{key}` must be in exactly one of SLACK_WRITES and NO_SLACK_WRITE");
            assert_eq!(readonly::refuses_command(&command_path(key), &none, false, false), write, "`{key}`");
            // --as-bot (the bot token) is no way around it.
            let as_bot = bot_intent::Flags { as_bot: true, has_as_bot: true, ..none };
            assert_eq!(readonly::refuses_command(&command_path(key), &as_bot, false, false), write, "`{key} --as-bot`");
        }
        for key in SLACK_WRITES.iter().chain(NO_SLACK_WRITE) {
            assert!(NATIVE.iter().any(|(k, _)| k == key), "`{key}` is no NATIVE command");
        }
        // The aliases yargs keeps in `argv._`.
        for alias in [&["ch", "invite"][..], &["channels", "create"], &["channel", "new"], &["channel", "mv"], &["todos", "complete"], &["todos", "remove"], &["todos", "delete"], &["drafts", "save"], &["drafts", "update"], &["drafts", "rm"], &["vote"]] {
            let path: Vec<String> = alias.iter().map(|w| w.to_string()).collect();
            assert!(readonly::refuses_command(&path, &none, false, false), "{alias:?}");
        }
        // The modes that write.
        assert!(readonly::refuses_command(&command_path("inbox nudge"), &none, true, false));
        assert!(readonly::refuses_command(&command_path("todo doctor"), &none, false, true));
        let push = bot_intent::Flags { pending: true, push: true, ..none };
        assert!(readonly::refuses_command(&command_path("ask"), &push, false, false));
        let pending = bot_intent::Flags { pending: true, ..none };
        assert!(!readonly::refuses_command(&command_path("ask"), &pending, false, false));
    }
}
