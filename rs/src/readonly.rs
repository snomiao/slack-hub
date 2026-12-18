//! ts/readonly.ts: read-only workspaces (a profile in profiles.json with
//! `"readonly": true`).
//!
//! Two layers, so a write command added later is refused without anyone
//! remembering to list it:
//!
//! 1. The HTTP layer (`api::Api::send`, `raw_post`) refuses every Web API
//!    method that is NOT on [`READ_METHODS`], before the request goes out. An
//!    allow-list: a method nobody classified is a write until someone says so.
//! 2. The global middleware (`middleware::run`) refuses the known write
//!    commands ([`refuses_command`]) before any API call, naming the command.
//!
//! There is no command-line escape: `slack auth readonly <name> --off` clears
//! the flag.

use crate::bot_intent::{self, Flags};
use crate::out;
use std::sync::Mutex;

/// ts/readonly.ts READ_METHODS: Web API methods that only read.
pub const READ_METHODS: &[&str] = &[
    "auth.test",
    "bots.info",
    "chat.getPermalink",
    "chat.scheduledMessages.list",
    "client.boot",
    "conversations.history",
    "conversations.info",
    "conversations.list",
    "conversations.members",
    "conversations.open",
    "conversations.replies",
    "drafts.list",
    "emoji.list",
    "files.info",
    "files.list",
    "lists.records.list",
    "pins.list",
    "reactions.get",
    "reactions.list",
    "saved.list",
    "search.all",
    "search.files",
    "search.messages",
    "slackLists.items.info",
    "slackLists.items.list",
    "team.info",
    "users.conversations",
    "users.getPresence",
    "users.info",
    "users.list",
    "users.lookupByEmail",
    "users.profile.get",
];

/// `method` without its `?query`.
fn bare(method: &str) -> &str {
    method.split_once('?').map_or(method, |(m, _)| m)
}

/// ts/readonly.ts isReadMethod.
pub fn is_read_method(method: &str) -> bool {
    READ_METHODS.contains(&bare(method))
}

/// ts/readonly.ts readonlyMessage.
pub fn message(workspace: &str, what: &str) -> String {
    format!("Error: workspace \"{workspace}\" is read-only (profiles.json \"readonly\": true); refusing {what}.")
}

/// The read-only workspace writes are refused for (ts/readonly.ts `armed`).
/// Process-wide, as the module's own state is: whichever `Api` sends.
static ARMED: Mutex<Option<String>> = Mutex::new(None);

/// ts/readonly.ts armReadonly (the CLI's `{ exit: true }`).
pub fn arm(workspace: &str) {
    *ARMED.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(workspace.to_string());
}

fn armed() -> Option<String> {
    ARMED.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
}

/// The refusal for a request of `method` while `armed` is the read-only
/// workspace, if it is refused.
pub fn method_refusal(armed: Option<&str>, method: &str) -> Option<String> {
    let w = armed?;
    (!is_read_method(method)).then(|| message(w, bare(method)))
}

/// ts/readonly.ts refuse: the line, exit 1 — at once, so no handler can
/// swallow it and carry on.
fn refuse(line: &str) -> ! {
    out::err(line);
    out::exit(1)
}

/// ts/readonly.ts guardMethod: before a Web API request.
pub fn guard_method(method: &str) {
    if let Some(line) = method_refusal(armed().as_deref(), method) {
        refuse(&line)
    }
}

/// ts/readonly.ts guardWrite: before a request that writes whatever it is
/// called (the upload slot).
pub fn guard_write(what: &str) {
    if let Some(w) = armed() {
        refuse(&message(&w, what))
    }
}

/// ts/readonly.ts readonlyRefusesCommand: whether the command in `path`
/// (`argv._`) writes to Slack. `eyes` / `fix`: `argv.eyes === true` /
/// `argv.fix === true`.
pub fn refuses_command(path: &[String], flags: &Flags, eyes: bool, fix: bool) -> bool {
    let a = path.first().map_or("", String::as_str);
    let b = path.get(1).map_or("", String::as_str);
    match (a, b) {
        ("inbox", "nudge") => eyes,
        ("todo", "doctor") => fix,
        ("agent", "run" | "status") => true,
        _ => bot_intent::is_write_command(path) && !bot_intent::is_read_mode(path, flags),
    }
}

/// ts/readonly.ts commandLabel: `argv._` as typed, up to two words.
pub fn command_label(path: &[String]) -> String {
    path.iter().take(2).cloned().collect::<Vec<_>>().join(" ")
}

/// ts/readonly.ts rawCommand: for `--async`, which queues before yargs
/// parses: the `-w`/`--workspace` value, the first two words that are not
/// options, and the mode flags (`Flags`, `eyes`, `fix`).
pub struct Raw {
    pub workspace: Option<String>,
    pub path: Vec<String>,
    pub flags: Flags,
    pub eyes: bool,
    pub fix: bool,
}

pub fn raw_command(args: &[String]) -> Raw {
    let mut raw = Raw { workspace: None, path: Vec::new(), flags: Flags { ls: false, pending: false, push: false, as_bot: false, has_as_bot: false }, eyes: false, fix: false };
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        i += 1;
        if a == "--" {
            break;
        }
        if a == "-w" || a == "--workspace" {
            raw.workspace = args.get(i).cloned();
            i += 1;
            continue;
        }
        if let Some(w) = a.strip_prefix("--workspace=") {
            raw.workspace = Some(w.to_string());
            continue;
        }
        if let Some(w) = a.strip_prefix("-w").filter(|_| !a.starts_with("--")) {
            raw.workspace = Some(w.strip_prefix('=').unwrap_or(w).to_string());
            continue;
        }
        if a.starts_with('-') {
            let name = a.trim_start_matches('-');
            let name = name.split_once('=').map_or(name, |(n, _)| n);
            match name {
                "eyes" => raw.eyes = true,
                "fix" => raw.fix = true,
                "ls" => raw.flags.ls = true,
                "pending" => raw.flags.pending = true,
                "push" => raw.flags.push = true,
                _ => {}
            }
            continue;
        }
        if raw.path.len() < 2 {
            raw.path.push(a.to_string());
        }
    }
    raw
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    fn flags() -> Flags {
        Flags { ls: false, pending: false, push: false, as_bot: false, has_as_bot: false }
    }

    #[test]
    fn reads_pass_writes_are_refused() {
        for m in ["conversations.history", "users.info?user=U00000001", "search.messages", "auth.test"] {
            assert_eq!(method_refusal(Some("acme"), m), None, "{m}");
        }
        for m in ["chat.postMessage", "chat.update", "chat.delete", "reactions.add", "reactions.remove", "files.getUploadURLExternal", "files.completeUploadExternal", "pins.add", "conversations.create", "conversations.join", "saved.add", "drafts.create", "slackLists.items.update", "agents.sessions.setStatus"] {
            assert_eq!(method_refusal(Some("acme"), m), Some(message("acme", m)), "{m}");
        }
    }

    #[test]
    fn an_unknown_method_is_a_write() {
        assert_eq!(
            method_refusal(Some("acme"), "brandNew.thing.write?x=1"),
            Some("Error: workspace \"acme\" is read-only (profiles.json \"readonly\": true); refusing brandNew.thing.write.".into())
        );
    }

    #[test]
    fn nothing_is_refused_unless_armed() {
        assert_eq!(method_refusal(None, "chat.postMessage"), None);
    }

    #[test]
    fn write_commands() {
        let f = flags();
        for c in [&["send"][..], &["react"], &["channel", "create"], &["ch", "invite"], &["upload"], &["schedule", "send"], &["drafts", "new"], &["lists", "add"], &["pinlog", "new"], &["todos", "add"], &["outbox", "flush"], &["agent", "run"], &["agent", "status"], &["ask"], &["poll"]] {
            assert!(refuses_command(&p(c), &f, false, false), "{c:?}");
        }
        for c in [&["read"][..], &["thread"], &["search"], &["news"], &["channel", "ls"], &["user", "get"], &["download"], &["auth", "ls"], &["auth", "readonly"], &["outbox", "add"], &["done"], &["todo", "ls"], &["inbox", "nudge"], &["todo", "doctor"]] {
            assert!(!refuses_command(&p(c), &f, false, false), "{c:?}");
        }
        assert!(refuses_command(&p(&["inbox", "nudge"]), &f, true, false));
        assert!(refuses_command(&p(&["todo", "doctor"]), &f, false, true));
        let ls = Flags { ls: true, ..flags() };
        assert!(!refuses_command(&p(&["ask"]), &ls, false, false));
        let pending = Flags { pending: true, ..flags() };
        assert!(!refuses_command(&p(&["ask"]), &pending, false, false));
        let push = Flags { pending: true, push: true, ..flags() };
        assert!(refuses_command(&p(&["ask"]), &push, false, false));
    }

    #[test]
    fn raw_arguments() {
        let r = raw_command(&p(&["-w", "acme", "send", "#general", "hi", "--code", "x"]));
        assert_eq!((r.workspace.as_deref(), r.path.clone()), (Some("acme"), p(&["send", "#general"])));
        assert!(refuses_command(&r.path, &r.flags, r.eyes, r.fix));
        let r = raw_command(&p(&["channel", "create", "x", "--workspace=other"]));
        assert_eq!((r.workspace.as_deref(), r.path.clone()), (Some("other"), p(&["channel", "create"])));
        assert_eq!(raw_command(&p(&["read", "-wacme"])).workspace.as_deref(), Some("acme"));
        assert_eq!(raw_command(&p(&["read", "-w=acme"])).workspace.as_deref(), Some("acme"));
        let r = raw_command(&p(&["inbox", "nudge", "--eyes"]));
        assert!(refuses_command(&r.path, &r.flags, r.eyes, r.fix));
        let r = raw_command(&p(&["ask", "--pending"]));
        assert!(!refuses_command(&r.path, &r.flags, r.eyes, r.fix));
        let r = raw_command(&p(&["read", "--", "-w", "acme"]));
        assert_eq!((r.workspace, r.path), (None, p(&["read"])));
    }

    #[test]
    fn same_list_as_the_typescript() {
        let ts = include_str!("../../ts/readonly.ts");
        let start = ts.find("READ_METHODS: ReadonlySet<string> = new Set([").expect("READ_METHODS in ts/readonly.ts");
        let body = &ts[start..ts[start..].find("]);").map(|e| start + e).expect("end of READ_METHODS")];
        let listed: Vec<&str> = body.split('"').skip(1).step_by(2).collect();
        assert_eq!(listed, READ_METHODS);
    }
}
