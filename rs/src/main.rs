//! slack-hub's `slack` command.
//!
//! Installed from npm, this binary is the command users run. A command runs
//! here once it has been ported and tests/parity.test.ts shows it behaves like
//! the TypeScript; until then it is handed back to the JavaScript the package
//! still ships, so nothing changes for users. See
//! https://github.com/snomiao/rustify/blob/main/docs/porting.md.

mod api;
mod attribution;
mod bot_intent;
mod cache;
mod channel;
mod cli;
mod config;
mod dotenv;
mod escapes;
mod gate;
mod guards;
mod identity;
mod js;
mod js_fallback;
mod jsre;
mod legacy;
mod locales;
mod mentions;
mod middleware;
mod msgfmt;
mod newlines;
mod news;
mod out;
mod quiet;
mod quiet_zones;
mod resolve;
mod search;
mod send;
mod sentlog;
mod settings;
mod slack;
mod target;
mod thread;
mod tz;
mod tznames;
mod unicode;
mod urlguard;
mod user;
#[cfg(test)]
mod write_text;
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
        Some("send") if native() => send::run(&args),
        Some("thread") if native() => thread::run(rest),
        Some("channel" | "channels" | "ch") if native() => channel::run(rest),
        Some("user" | "usr") if native() => user::run(rest),
        // An identity's errors come before any command is parsed.
        _ if who.is_some() && native() => match middleware::prelude(&args) {
            Ok(_) => js_fallback::run(JS_ENTRY),
            Err(stop) => stop.finish(),
        },
        _ => js_fallback::run(JS_ENTRY),
    }
}
