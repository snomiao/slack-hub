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
//! 5. the command's handler, from [`NATIVE`] if it is ported, else the
//!    JavaScript the package still ships (the hand-back), so nothing changes
//!    for users.
//!
//! Before all of them, as ts/cli.ts main() starts: the update check
//! (`update_check::start`; its notice is printed by `out::exit`), and
//! `slack upgrade`, answered at once (`upgrade_args`).
//!
//! A command runs here once the parity suites (tests/parity.test.ts,
//! tests/parity/) show it behaves like the TypeScript. See
//! https://github.com/snomiao/rustify/blob/main/docs/porting.md.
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
//! `ready.who`/`ready.kind`. It exits with `out::exit`, fails like a thrown
//! error with `cli::fail`, and hands back with `out::hand_back()` (only
//! before anything reached stdout). Then add one line to [`NATIVE`] under
//! the command's level key (`"channel ls"`, `"auth login $0"`; see
//! rs/src/cli_table.rs), and parity cases.
//!
//! A handler written the old way, `pub fn run(args: &[String]) -> !` that
//! parses with `cli::parse` and calls `middleware::ready`, can be listed as
//! it is with [`Native::Legacy`]; moving it to [`Native::Handler`] means
//! taking its options from `argv` instead of `cli::parse`, and `ready`
//! instead of `middleware::ready(…)`.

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
mod identity;
mod inbox;
mod jobs;
mod js;
mod js_fallback;
mod jsre;
mod legacy;
mod lists;
mod locales;
mod mentions;
mod middleware;
mod msgfmt;
mod newlines;
mod news;
mod nodepath;
mod out;
mod outbox;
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
mod slack;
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
use yargs::{Argv, Fail, Outcome, Pending, Validated};

/// The package's JavaScript entry, relative to the package root: what the
/// published `slack` runs today. That is `bin` (ts/cli.ts, under bun), not
/// `publishConfig.bin` (the bundle dist/cli.js), which npm does not apply.
pub const JS_ENTRY: &str = "ts/cli.ts";

/// A ported command handler: see "Adding a command" above.
pub type Handler = fn(&Ready, &Argv) -> !;

/// How a command is answered here.
#[allow(dead_code)] // `Legacy` is for handlers on their way here.
pub enum Native {
    Handler(Handler),
    /// A handler from before yargs.rs: `run(args)` with the arguments as
    /// given (`@who` included), which parses them itself and runs main()'s
    /// steps itself (`middleware::ready`). It is called when yargs finds
    /// nothing wrong and the command line starts with the command as typed
    /// (what the old main()'s match on the first word let through); else
    /// the command line is handed back. A usage error is answered here,
    /// after the middleware, as for any command.
    Legacy(fn(&[String]) -> !),
}

/// The commands answered here, by yargs level key: the handler keys from the
/// top (`"channel ls"`; a `$0` default command is `"auth login $0"`, or its
/// first alias, `"todos ls"`). Every other command's handler is the
/// JavaScript's.
const NATIVE: &[(&str, Native)] = &[
    ("search", Native::Handler(search::run)),
    ("news", Native::Handler(news::run)),
    ("read", Native::Handler(read::run)),
    ("send", Native::Handler(send::run)),
    ("reply", Native::Handler(reply::run)),
    ("edit", Native::Handler(edit::edit)),
    ("tick", Native::Handler(edit::tick)),
    ("delete", Native::Handler(delete::run)),
    ("react", Native::Handler(react::run)),
    ("schedule send", Native::Handler(schedule::send)),
    ("schedule ls", Native::Handler(schedule::ls)),
    ("schedule rm", Native::Handler(schedule::rm)),
    ("doctor", Native::Handler(doctor::run)),
    ("thread", Native::Handler(thread::run)),
    ("dump", Native::Handler(dump::run)),
    ("channel ls", Native::Handler(channel::ls)),
    ("channel get", Native::Handler(channel::get)),
    ("channel invite", Native::Handler(channel_write::invite)),
    ("channel create", Native::Handler(channel_write::create)),
    ("channel rename", Native::Handler(channel_write::rename)),
    ("files ls", Native::Handler(files::ls)),
    ("download", Native::Handler(files::download)),
    ("upload", Native::Handler(files::upload)),
    ("user ls", Native::Handler(user::ls)),
    ("user get", Native::Handler(user::get)),
    ("ask", Native::Handler(ask::run)),
    ("poll", Native::Handler(ask::poll::run)),
    ("auth $0", Native::Handler(auth::help)),
    ("auth token", Native::Handler(auth::token)),
    ("auth env", Native::Handler(auth::env)),
    ("auth tokens", Native::Handler(auth::tokens)),
    ("auth save", Native::Handler(auth::save)),
    ("auth ls", Native::Handler(auth::ls)),
    ("auth use", Native::Handler(auth::use_)),
    ("auth readonly", Native::Handler(auth::readonly)),
    ("auth logout", Native::Handler(auth::logout)),
    ("auth login $0", Native::Handler(auth::login)),
    ("auth login chrome", Native::Handler(auth_import::login_chrome)),
    ("auth login firefox", Native::Handler(auth_import::login_firefox)),
    ("auth app", Native::Handler(auth_import::app)),
    ("auth cookie", Native::Handler(auth_import::cookie)),
    ("auth firefox", Native::Handler(auth_import::firefox)),
    ("login", Native::Handler(auth::login)),
    ("relay init", Native::Handler(relay_init::init)),
    ("relay health", Native::Handler(relay_init::health)),
    ("init", Native::Handler(alias::init)),
    ("alias ls", Native::Handler(alias::ls)),
    ("alias set", Native::Handler(alias::set)),
    ("alias unset", Native::Handler(alias::unset)),
    ("alias who", Native::Handler(alias::who)),
    ("alias import", Native::Handler(alias::import)),
    ("inbox ls", Native::Handler(inbox::ls)),
    ("inbox nudge", Native::Handler(inbox::nudge)),
    ("inbox listen", Native::Handler(inbox::listen)),
    ("done", Native::Handler(inbox::done)),
    ("todos ls", Native::Handler(todos::ls)),
    ("todos add", Native::Handler(todos::add)),
    ("todos done", Native::Handler(todos::done)),
    ("todos edit", Native::Handler(todos::edit)),
    ("todos rm", Native::Handler(todos::rm)),
    ("drafts ls", Native::Handler(drafts::ls)),
    ("drafts new", Native::Handler(drafts::new)),
    ("drafts get", Native::Handler(drafts::get)),
    ("drafts edit", Native::Handler(drafts::edit)),
    ("drafts delete", Native::Handler(drafts::delete)),
    ("lists $0", Native::Handler(lists::read)),
    ("lists create", Native::Handler(lists::create)),
    ("lists add", Native::Handler(lists::add)),
    ("lists set", Native::Handler(lists::set)),
    ("lists share", Native::Handler(lists::share)),
    ("outbox add", Native::Handler(outbox::add)),
    ("outbox ls", Native::Handler(outbox::ls)),
    ("outbox flush", Native::Handler(outbox::flush)),
    ("sent", Native::Handler(sent::run)),
    ("jobs", Native::Handler(jobs::jobs)),
    ("_post-worker", Native::Handler(jobs::worker)),
    ("pinlog new", Native::Handler(pinlog::new)),
    ("pinlog set", Native::Handler(pinlog::set)),
    ("pinlog note", Native::Handler(pinlog::note)),
    ("pinlog get", Native::Handler(pinlog::get)),
    ("pinlog ls", Native::Handler(pinlog::ls)),
    ("pinlog pin", Native::Handler(pinlog::pin)),
    ("todo ls", Native::Handler(todo::ls)),
    ("todo set", Native::Handler(todo::set)),
    ("todo flag", Native::Handler(todo::flag)),
    ("todo doctor", Native::Handler(todo::doctor)),
    ("mytodo ls", Native::Handler(todo::mytodo_ls)),
    ("agent status", Native::Handler(agent::status)),
    ("agent run", Native::Handler(agent::run)),
    ("tail", Native::Handler(tail::run)),
    ("stream", Native::Handler(stream::run)),
    ("watch", Native::Handler(stream::watch)),
];

/// `SLACK_HUB_NO_NATIVE=1` hands every command back to the JavaScript: the
/// way out for a user if a ported command misbehaves.
fn native() -> bool {
    std::env::var_os("SLACK_HUB_NO_NATIVE").is_none()
}

/// The update check (README "Updates", rs/src/update_check.rs) at level
/// `auto`: a newer version is installed in the background, into a global
/// install the user can write to. ts/cli.ts main() passes the same.
fn updates_config() -> update_check::Config<'static> {
    update_check::Config {
        tool: "slack-hub",
        package: "slack-hub",
        current: env!("CARGO_PKG_VERSION"),
        root: js_fallback::package_root(),
        level: update_check::Level::Auto,
        interval: update_check::DAY,
    }
}

/// What `update_check::start` keeps to say once the command is done.
static UPDATES: std::sync::Mutex<Option<update_check::Updates>> = std::sync::Mutex::new(None);

/// The update notice `update_check::start` kept, if any, on stderr: once,
/// when a natively answered command ends (`out::exit`). ts/cli.ts prints it
/// at exit too. A hand-back never gets here: the JavaScript prints it.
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
/// way: yargs' help and usage errors from the table, else the JavaScript.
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
    update_check::remember_environment();
    let args = std::env::args_os().skip(1).map(|a| a.into_string()).collect::<Result<Vec<String>, _>>();
    let updates = updates_config();
    // At most once a day a check in the background, before anything is
    // answered or handed back. Not for `upgrade`, which checks the registry
    // itself and must not race a background install (ts/cli.ts skips it too).
    if !args.as_deref().is_ok_and(update_check::is_upgrade) {
        let kept = update_check::start(&updates);
        *UPDATES.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(kept);
    }
    let Ok(args) = args else {
        js_fallback::run(JS_ENTRY)
    };
    if !native() {
        js_fallback::run(JS_ENTRY)
    }
    let args = as_typed(&args);
    if let Some(rest) = upgrade_args(args) {
        std::process::exit(update_check::upgrade(&updates, rest))
    }
    // The bare version command diagnoses this executable independently of
    // workspace configuration, which can otherwise require a hand-back.
    if args == ["--version"] {
        out::out(&version());
        out::exit(0)
    }
    // yargs-parser refuses to load on a node older than this says.
    if std::env::var_os("YARGS_MIN_NODE_VERSION").is_some() {
        out::hand_back()
    }
    // main() up to yargs: the dotenv files, `ask --choices`, then `@who`.
    let pre = middleware::prelude(args).unwrap_or_else(|stop| stop.finish());
    // `--async` (any command): queued for the worker, before yargs.
    match jobs::async_command_args(&pre.who_rest) {
        Err(message) => cli::fail(&message),
        Ok(q) if q.enabled => {
            // A write on a read-only workspace is refused now, not queued to fail later.
            let raw = readonly::raw_command(&q.args);
            if let Some(name) = cli::hand_back_on(pre.cfg.readonly_profile_for(raw.workspace.as_deref())) {
                if readonly::refuses_command(&raw.path, &raw.flags, raw.eyes, raw.fix) {
                    cli::fail(&readonly::message(&name, &format!("{} --async", raw.path.first().map_or("", String::as_str))));
                }
            }
            jobs::queue(&pre.cfg, pre.who.as_deref(), q)
        }
        Ok(_) => {}
    }
    // yargs' own text is answered only as it was generated (English, 80 columns).
    let as_generated = yargs::text_as_generated(|k| pre.cfg.env.get(k).map(str::to_string));
    match yargs::parse(&pre.rest) {
        Outcome::Help(text) => {
            if !as_generated {
                out::hand_back()
            }
            out::out(text);
            out::exit(0)
        }
        Outcome::Version => {
            out::out(&version());
            out::exit(0)
        }
        Outcome::Fail(fail) => usage_error(fail, as_generated),
        Outcome::HandBack => out::hand_back(),
        Outcome::Pending(pending) => dispatch(args, pre, *pending, as_generated),
    }
}

/// The global middleware, yargs' validation, then the handler.
fn dispatch(args: &[String], pre: Prelude, pending: Pending, as_generated: bool) -> ! {
    let Ok(before) = pending.argv() else { out::hand_back() };
    let native = NATIVE.iter().find(|(path, _)| *path == pending.path()).map(|(_, n)| n);
    let typed = pending.typed().to_vec();
    // yargs validates after the middleware; it reads nothing the middleware
    // changes, so it can be worked out first (and printed after).
    let validated = pending.validate();
    if let (Some(Native::Legacy(run)), Validated::Run(_)) = (native, &validated) {
        if pre.rest.starts_with(&typed) {
            run(args)
        }
        out::hand_back()
    }
    let mut argv = Value::Object(before.0.clone());
    let ready = middleware::run(pre, &mut argv).unwrap_or_else(|stop| stop.finish());
    match validated {
        Validated::HandBack => out::hand_back(),
        Validated::Fail(fail) => usage_error(fail, as_generated),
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
            match native {
                Some(Native::Handler(handler)) => handler(&ready, &run.argv),
                _ => out::hand_back(),
            }
        }
    }
}

/// ts/cli.ts's `.fail()`: the message, an empty line, the help; exit 1.
fn usage_error(fail: Fail, as_generated: bool) -> ! {
    if !as_generated {
        out::hand_back()
    }
    match &fail.message {
        Some(m) => out::err(m),
        None => out::err_null(),
    }
    out::err("");
    out::err(fail.help);
    out::exit(1)
}

/// `--version`: the version in the package.json of the npm package this
/// binary was installed with (yargs prints its package's), else the binary's.
fn version() -> String {
    let Some(root) = js_fallback::package_root() else {
        let manifest = serde_json::from_str::<serde_json::Value>(include_str!("../../package.json")).ok();
        let version = manifest.as_ref()
            .and_then(|p| p.get("version"))
            .and_then(serde_json::Value::as_str)
            .unwrap_or(env!("CARGO_PKG_VERSION"));
        return format!("{version} (rust, dev)");
    };
    let text = std::fs::read_to_string(root.join("package.json")).unwrap_or_default();
    match serde_json::from_str::<serde_json::Value>(&text).ok().as_ref().and_then(|p| p.get("version")) {
        Some(serde_json::Value::String(v)) if !v.is_empty() => {
            let source = if root.join(".git").exists() {
                git_revision(&root).map_or_else(|| "dev".into(), |sha| format!("git {sha}"))
            } else {
                "release".into()
            };
            let mut banner = format!("{v} (rust, {source})");
            // The packaged TypeScript entry uses Bun and the same manifest
            // version. Describe the route without starting the fallback.
            if root.join(JS_ENTRY).is_file() {
                banner.push_str(&format!("\n-> {v} (bun, {source})"));
            }
            banner
        },
        _ => out::hand_back(),
    }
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
