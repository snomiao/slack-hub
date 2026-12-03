//! slack-hub's `slack` command.
//!
//! Installed from npm, this binary is the command users run. Every command
//! line is read as ts/cli.ts reads it (yargs.rs, driven by the command table
//! generated from ts/cli.ts), so what yargs answers on its own (`--help` for
//! every command, `--version`, usage errors) is answered here. A command
//! runs here once it has been ported and the parity suites (tests/parity.test.ts,
//! tests/parity/) show it behaves like the TypeScript; until then it is handed
//! back to the JavaScript the package still ships, so nothing changes for
//! users. See https://github.com/snomiao/rustify/blob/main/docs/porting.md.

mod api;
mod cache;
mod cli;
mod cli_table;
mod config;
mod js;
mod js_fallback;
mod legacy;
mod middleware;
mod msgfmt;
mod newlines;
mod news;
mod out;
mod search;
mod thread;
mod slack;
mod yargs;

use middleware::Gate;
use yargs::{Argv, Fail, Outcome, Validated};

/// The package's JavaScript entry, relative to the package root: what the
/// published `slack` runs today. That is `bin` (ts/cli.ts, under bun), not
/// `publishConfig.bin` (the bundle dist/cli.js), which npm does not apply.
pub const JS_ENTRY: &str = "ts/cli.ts";

/// A ported command handler: it gets the argv yargs would give the
/// TypeScript's handler, and ends the process (or hands back).
type Handler = fn(&Argv) -> !;

/// The commands answered here, by yargs level key (`"channel ls"`; a `$0`
/// default command goes by its first alias, `"todos ls"`, or by `"lists $0"`).
/// Every other command's handler is the JavaScript's.
const NATIVE: &[(&str, Handler)] = &[
    ("search", search::run),
    ("news", news::run),
    ("thread", thread::run),
];

/// `SLACK_HUB_NO_NATIVE=1` hands every command back to the JavaScript: the
/// way out for a user if a ported command misbehaves.
fn native() -> bool {
    std::env::var_os("SLACK_HUB_NO_NATIVE").is_none()
}

/// ts/identity.ts splitWho: `slack @<who> …` acts as a named identity.
fn identity(word: &str) -> bool {
    let Some(name) = word.strip_prefix('@') else { return false };
    let b = name.as_bytes();
    (1..=64).contains(&b.len())
        && (b[0].is_ascii_lowercase() || b[0].is_ascii_digit())
        && b.iter().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'.' | b'_' | b'-'))
}

fn main() {
    let Ok(args) = std::env::args_os().skip(1).map(|a| a.into_string()).collect::<Result<Vec<String>, _>>() else {
        js_fallback::run(JS_ENTRY)
    };
    if !native() {
        js_fallback::run(JS_ENTRY)
    }
    // bun drops a `--` that comes right after the script: ts/cli.ts never sees it.
    let args = if args.first().is_some_and(|a| a == "--") { &args[1..] } else { &args[..] };
    // An identity is applied before yargs runs: not ported yet.
    if args.first().is_some_and(|a| identity(a)) {
        out::hand_back()
    }
    // yargs-parser refuses to load on a node older than this says.
    if std::env::var_os("YARGS_MIN_NODE_VERSION").is_some() {
        out::hand_back()
    }
    let Ok(env) = config::startup_env() else { out::hand_back() };
    // yargs' own text is answered only as it was generated (English, 80 columns).
    let as_generated = || yargs::text_as_generated(|k| env.get(k).map(str::to_string));
    match yargs::parse(args) {
        Outcome::Help(text) => {
            if !as_generated() {
                out::hand_back()
            }
            out::out(text);
            out::exit(0)
        }
        Outcome::Version => {
            out::out(&version());
            out::exit(0)
        }
        Outcome::Fail(fail) => usage_error(fail, as_generated()),
        Outcome::HandBack => out::hand_back(),
        Outcome::Pending(pending) => {
            let Ok(argv) = pending.argv() else { out::hand_back() };
            // The global middleware, then yargs' validation, then the handler.
            let gate = middleware::run(&argv);
            match (gate, pending.validate()) {
                (_, Validated::HandBack) => out::hand_back(),
                (Gate::Pass, Validated::Fail(fail)) => usage_error(fail, as_generated()),
                (Gate::Pass, Validated::Nothing) => out::exit(0),
                (_, Validated::Run(run)) => match NATIVE.iter().find(|(path, _)| *path == run.path) {
                    Some((_, handler)) => handler(&run.argv),
                    None => out::hand_back(),
                },
                (Gate::NotPorted, _) => out::hand_back(),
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
    let Some(root) = js_fallback::package_root() else { return env!("CARGO_PKG_VERSION").to_string() };
    let text = std::fs::read_to_string(root.join("package.json")).unwrap_or_default();
    match serde_json::from_str::<serde_json::Value>(&text).ok().as_ref().and_then(|p| p.get("version")) {
        Some(serde_json::Value::String(v)) if !v.is_empty() => v.clone(),
        _ => out::hand_back(),
    }
}
