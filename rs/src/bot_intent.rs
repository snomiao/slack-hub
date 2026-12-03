//! ts/botIntent.ts: which commands write, and the refusal to act as the user
//! when the caller clearly meant the bot.

/// Write commands, as `argv._` spells them (aliases included).
const WRITES: &[&str] = &[
    "send", "reply", "outbox flush", "channel invite", "channels invite", "ch invite", "inbox nudge", "ask", "poll", "vote", "edit", "tick", "delete", "react", "upload",
    "schedule send", "schedule rm",
    "pinlog new", "pinlog set", "pinlog note", "pinlog pin",
    "todo set", "todo flag",
    "todos add", "todos done", "todos complete", "todos edit", "todos rm", "todos remove", "todos delete",
    "lists create", "lists add", "lists set", "lists share",
    "drafts new", "drafts save", "drafts edit", "drafts update", "drafts delete", "drafts rm",
    "channel create", "channel new", "channel rename", "channel mv",
];

/// ts/botIntent.ts isWriteCommand; `path` is `argv._`, each `String()`-ed.
pub fn is_write_command(path: &[String]) -> bool {
    let raw = path.first().map_or("", String::as_str);
    let b = path.get(1).map_or("", String::as_str);
    let a = match raw {
        "channels" | "ch" => "channel",
        other => other,
    };
    WRITES.contains(&a) || WRITES.contains(&format!("{a} {b}").as_str())
}

/// The options isReadMode and botIntentRefusal look at.
pub struct Flags {
    pub ls: bool,
    pub pending: bool,
    pub push: bool,
    /// `argv["as-bot"] === true`.
    pub as_bot: bool,
    /// `"as-bot" in argv`: the command has --as-bot.
    pub has_as_bot: bool,
}

/// ts/botIntent.ts isReadMode: `ask --ls`, and `ask --pending` without --push.
pub fn is_read_mode(path: &[String], f: &Flags) -> bool {
    path.first().map(String::as_str) == Some("ask") && (f.ls || (f.pending && !f.push))
}

pub struct Intent<'a> {
    pub bot_token_source: Option<&'a str>,
    pub global_paths: &'a [String],
    pub slack_token_set: bool,
    pub active_token_is_bot: bool,
}

/// ts/botIntent.ts botIntentRefusal.
pub fn refusal(path: &[String], f: &Flags, intent: &Intent) -> Option<String> {
    let src = intent.bot_token_source?;
    if intent.global_paths.iter().any(|p| p == src) || intent.slack_token_set || intent.active_token_is_bot {
        return None;
    }
    if !is_write_command(path) || is_read_mode(path, f) || f.as_bot {
        return None;
    }
    let from = if src == "shell" { "exported in the environment".to_string() } else { format!("set in {src}") };
    let cmd = path.iter().take(2).cloned().collect::<Vec<_>>().join(" ");
    Some(
        [
            format!("Error: refusing to act as YOU — SLACK_BOT_TOKEN is {from}, but `{cmd}` would use your user session, not the bot."),
            if f.has_as_bot { "  As the app:   add --as-bot".into() } else { "  This command has no --as-bot: it can only act as a user.".into() },
            "  As yourself:  set SLACK_TOKEN, or clear the bot token for this run (SLACK_BOT_TOKEN= slack ...)".into(),
        ]
        .join("\n"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn writes() {
        assert!(is_write_command(&p(&["send"])));
        assert!(is_write_command(&p(&["ch", "invite"])));
        assert!(is_write_command(&p(&["channels", "create", "x"])));
        assert!(!is_write_command(&p(&["search"])));
        assert!(!is_write_command(&p(&["channel", "ls"])));
        assert!(!is_write_command(&p(&[])));
        let none = Flags { ls: false, pending: true, push: false, as_bot: false, has_as_bot: true };
        assert!(is_read_mode(&p(&["ask"]), &none));
        assert!(!is_read_mode(&p(&["poll"]), &none));
    }

    /// The texts are ts/botIntent.ts botIntentRefusal's for the same inputs.
    #[test]
    fn refusals_as_the_typescript_words_them() {
        let g = ["/h/.slack-cli/.env.local".to_string(), "/h/.config/slack-cli/.env".to_string()];
        let intent = |src: &'static str| Intent { bot_token_source: Some(src), global_paths: &g, slack_token_set: false, active_token_is_bot: false };
        let flags = |has_as_bot: bool, pending: bool| Flags { ls: false, pending, push: false, as_bot: false, has_as_bot };
        assert_eq!(
            refusal(&p(&["send"]), &flags(true, false), &intent("shell")).as_deref(),
            Some("Error: refusing to act as YOU — SLACK_BOT_TOKEN is exported in the environment, but `send` would use your user session, not the bot.\n  As the app:   add --as-bot\n  As yourself:  set SLACK_TOKEN, or clear the bot token for this run (SLACK_BOT_TOKEN= slack ...)")
        );
        assert_eq!(
            refusal(&p(&["react"]), &flags(false, false), &intent("/w/.env")).as_deref(),
            Some("Error: refusing to act as YOU — SLACK_BOT_TOKEN is set in /w/.env, but `react` would use your user session, not the bot.\n  This command has no --as-bot: it can only act as a user.\n  As yourself:  set SLACK_TOKEN, or clear the bot token for this run (SLACK_BOT_TOKEN= slack ...)")
        );
        assert_eq!(refusal(&p(&["channels", "invite", "x"]), &flags(false, false), &intent("/h/.config/slack-cli/.env")), None);
        assert_eq!(refusal(&p(&["ask"]), &flags(true, true), &intent("shell")), None);
    }
}
