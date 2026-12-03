//! ts/cli.ts main()'s global middleware: where it runs, and what of it is
//! answered here yet.
//!
//! yargs runs it (`.middleware(async (argv) => { … }, true)`) once the command
//! and its positionals are known and the "Not enough non-option arguments"
//! check has passed, but before the rest of the validation: so it decides
//! whether a usage error such as "Unknown argument" is printed at all (without
//! a token, "No Slack token found" comes first), and it runs before every
//! handler. In the TypeScript it applies `slack @<who>` identities (`--as-bot`
//! for a bot identity, the refusal of `--as-bot` for a user one), then, for
//! every command but `auth`, `login`, `agent`, `sent` and `relay` (and none at
//! all), resolves the token (or starts the login wizard when nothing is
//! configured), refuses a write that would act as the user by mistake
//! (botIntentRefusal, userSessionRefusal) and exits 2 on a refusal.
//!
//! [`run`] takes the argv yargs gives the middleware
//! ([`crate::yargs::Pending::argv`]): `_` holds the commands as typed (`"ch"`,
//! not `"channel"`) then the other positionals, as strings; `--` arguments are
//! still apart under `"--"`. main.rs calls it before validation and acts on
//! the [`Gate`]. Port the rest of the middleware here: printing a refusal or
//! an error and exiting is the middleware's to do (`out::err`, `out::exit`);
//! returning [`Gate::Pass`] lets yargs go on.
//!
//! `slack @<who> …` never reaches here yet: main.rs hands every command line
//! that starts with an identity back to the JavaScript.

use crate::js;
use crate::yargs::Argv;

/// What the middleware did.
pub enum Gate {
    /// It let the command line through without a word: validation, then the
    /// handler, run as yargs runs them.
    Pass,
    /// What it would do here is not ported. A usage error is then handed back
    /// (it may never be printed); a handler runs only if it does the
    /// middleware's part itself (search, news and thread resolve the token
    /// the same way, and none of them is a write that could be refused).
    NotPorted,
}

/// The commands for which the middleware returns before reading anything.
const TOKENLESS: &[&str] = &["auth", "login", "agent", "sent", "relay"];

pub fn run(argv: &Argv) -> Gate {
    // `const cmd = String((argv._ ?? [])[0] ?? "")`
    let cmd = argv.positionals().first().map(|v| js::to_string(Some(v))).unwrap_or_default();
    if cmd.is_empty() || TOKENLESS.contains(&cmd.as_str()) {
        Gate::Pass
    } else {
        Gate::NotPorted
    }
}
