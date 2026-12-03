//! slack-hub's `slack` command.
//!
//! Installed from npm, this binary is the command users run. A command runs
//! here once it has been ported and tests/parity.test.ts shows it behaves like
//! the TypeScript; until then it is handed back to the JavaScript the package
//! still ships, so nothing changes for users. See
//! https://github.com/snomiao/rustify/blob/main/docs/porting.md.

mod alias;
mod api;
mod auth;
mod bot_intent;
mod cache;
mod channel;
mod cli;
mod config;
mod dotenv;
mod identity;
mod inbox;
mod js;
mod js_fallback;
mod legacy;
mod middleware;
mod msgfmt;
mod newlines;
mod news;
mod out;
mod profiles_write;
mod relay_init;
mod resolve;
mod scope;
mod search;
mod settings;
mod slack;
mod target;
mod thread;
mod tz;
mod tznames;
mod unicode;
mod user;
mod yaml;

/// The package's JavaScript entry, relative to the package root: what the
/// published `slack` runs today. That is `bin` (ts/cli.ts, under bun), not
/// `publishConfig.bin` (the bundle dist/cli.js), which npm does not apply.
pub const JS_ENTRY: &str = "ts/cli.ts";

/// `SLACK_HUB_NO_NATIVE=1` hands every command back to the JavaScript: the
/// way out for a user if a ported command misbehaves.
fn native() -> bool {
    std::env::var_os("SLACK_HUB_NO_NATIVE").is_none()
}

fn main() {
    let Ok(args) = std::env::args_os().skip(1).map(|a| a.into_string()).collect::<Result<Vec<String>, _>>() else {
        js_fallback::run(JS_ENTRY)
    };
    // `slack @<who> <command> …`: the command is the word after it.
    let (who, rest) = identity::split_who(&args);
    match rest.first().map(String::as_str) {
        // `slack --version`, answered by the binary itself.
        Some("--version") if args.len() == 1 && native() => println!("{}", env!("CARGO_PKG_VERSION")),
        Some("search") if native() => search::run(&args),
        Some("news") if native() => news::run(&args),
        Some("thread") if native() => thread::run(&args),
        Some("channel" | "channels" | "ch") if native() => channel::run(&args),
        Some("user" | "usr") if native() => user::run(&args),
        Some("init") if native() => alias::run_init(&args),
        Some("alias") if native() => alias::run(&args),
        Some("inbox") if native() => inbox::run(&args),
        Some("done") if native() => inbox::run_done(&args),
        // Not after `@<who>` yet: the identity would have to be applied first.
        Some("auth") if who.is_none() && native() => auth::run(&args),
        Some("login") if who.is_none() && native() => auth::run_login(&args),
        Some("relay") if who.is_none() && native() => relay_init::run(&args),
        // An identity's errors come before any command is parsed.
        _ if who.is_some() && native() => match middleware::prelude(&args) {
            Ok(_) => js_fallback::run(JS_ENTRY),
            Err(stop) => stop.finish(),
        },
        _ => js_fallback::run(JS_ENTRY),
    }
}
