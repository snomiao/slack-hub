//! `slack doctor` (ts/cli.ts cmdDoctor) and the bot messaging diagnosis
//! behind it (ts/botdoctor.ts diagnoseBotMessaging, formatDiagnosis): can the
//! bot token carry a two-way DM? It reads the scopes from auth.test's
//! `x-oauth-scopes` header and the app id from bots.info. `send --as-bot` and
//! `schedule send --as-bot` say the compact form after a bot DM
//! (`bot_dm_note`).

use crate::api::{Api, Fail};
use crate::middleware::Ready;
use crate::yargs::Argv;
use crate::{cli, js, out};
use serde_json::Value;

/// Scopes required to DM a user as the bot.
const DM_SEND_SCOPES: [&str; 2] = ["chat:write", "im:write"];
/// Scopes required to read the user's reply to that DM.
const DM_REPLY_SCOPES: [&str; 2] = ["im:history", "im:read"];

/// ts/botdoctor.ts BotMessagingDiagnosis.
pub struct Diagnosis {
    pub ok: bool,
    pub can_send: bool,
    /// authScopes' `userId` (`?? ""` of what Slack sent).
    pub bot_user_id: Value,
    /// bots.info's `app_id`, `""` when it could not be read.
    pub app_id: Value,
    pub granted: Vec<String>,
    pub missing_send: Vec<&'static str>,
    pub missing_reply: Vec<&'static str>,
}

/// diagnoseBotMessaging: auth.test's scopes (its failure is the error), then
/// the app id from bots.info (best-effort).
pub fn diagnose(api: &Api, token: &str) -> Result<Diagnosis, Fail> {
    let a = api.auth_scopes(token, None)?;
    let mut app_id = Value::String(String::new());
    if js::truthy(Some(&a.bot_id)) {
        let bot = js::to_string(Some(&a.bot_id));
        match api.get(token, "bots.info", &[("bot", &bot)], None) {
            Ok(resp) => app_id = js::coalesce(js::get(js::get(Some(&resp), "bot"), "app_id"), None).cloned().unwrap_or_else(|| Value::String(String::new())),
            // What the JavaScript reads differently is the JavaScript's.
            Err(Fail::HandBack) => return Err(Fail::HandBack),
            Err(_) => {}
        }
    }
    let has = |s: &str| a.scopes.iter().any(|x| x == s);
    let missing_send: Vec<&'static str> = DM_SEND_SCOPES.into_iter().filter(|s| !has(s)).collect();
    let missing_reply: Vec<&'static str> = DM_REPLY_SCOPES.into_iter().filter(|s| !has(s)).collect();
    Ok(Diagnosis {
        ok: missing_send.is_empty() && missing_reply.is_empty(),
        can_send: missing_send.is_empty(),
        bot_user_id: a.user_id,
        app_id,
        granted: a.scopes,
        missing_send,
        missing_reply,
    })
}

/// `d.appId ? https://api.slack.com/apps/<id> : https://api.slack.com/apps`.
pub fn app_url(d: &Diagnosis) -> String {
    if js::truthy(Some(&d.app_id)) {
        format!("https://api.slack.com/apps/{}", js::to_string(Some(&d.app_id)))
    } else {
        "https://api.slack.com/apps".into()
    }
}

/// `x || fallback` in a template literal.
fn or(v: &Value, fallback: &str) -> String {
    if js::truthy(Some(v)) {
        js::to_string(Some(v))
    } else {
        fallback.into()
    }
}

/// formatDiagnosis: the guidance; `compact` leaves out the identity and
/// scope lines `slack doctor` ends with.
pub fn format_diagnosis(d: &Diagnosis, compact: bool) -> Vec<String> {
    let url = app_url(d);
    let mut lines: Vec<String> = Vec::new();
    if d.ok {
        lines.push("✓ Bot DM scopes are complete (send + read replies).".into());
        lines.push("  Two-way replies also require the Messages Tab, which is not API-detectable.".into());
        lines.push("  If recipients see \"Sending messages to this app is turned off\", enable it:".into());
        lines.push(format!("  {url} → App Home → \"Messages Tab\" ON + \"Allow users to send messages\"."));
    } else {
        if !d.can_send {
            lines.push(format!("⚠ This bot CANNOT send DMs — missing scope(s): {}.", d.missing_send.join(", ")));
        } else {
            lines.push("⚠ This bot can send DMs, but the user's replies will NOT be readable.".into());
        }
        lines.push("  Make escalation DMs two-way:".into());
        lines.push(format!("  1. {url} → App Home → enable \"Messages Tab\" and check"));
        lines.push("     \"Allow users to send Slash commands and messages\".".into());
        lines.push(format!("  2. OAuth & Permissions → add Bot Token Scopes: {}", [d.missing_send.clone(), d.missing_reply.clone()].concat().join(", ")));
        lines.push("  3. Reinstall the app to apply the new scopes.".into());
    }
    if !compact {
        let granted = d.granted.join(", ");
        lines.push(String::new());
        lines.push(format!("  Bot user:       {}", or(&d.bot_user_id, "(unknown)")));
        lines.push(format!("  App ID:         {}", or(&d.app_id, "(unknown — bots.info unavailable)")));
        lines.push(format!("  Granted scopes: {}", if granted.is_empty() { "(none reported)" } else { &granted }));
    }
    lines
}

/// What `send --as-bot` and `schedule send --as-bot` say on stderr after a
/// message to a DM: the compact diagnosis, or, with every scope there, the
/// Messages Tab note. `None` when the diagnosis failed (best-effort, after
/// the write: never a failure).
pub fn bot_dm_note(api: &Api, token: &str, target_s: &str) -> Option<Vec<String>> {
    let d = diagnose(api, token).ok()?;
    if d.ok {
        return Some(vec![format!("Note: if {target_s} can't reply (app messaging may be off), enable Messages Tab: {} → App Home.", app_url(&d))]);
    }
    Some(format_diagnosis(&d, true))
}

/// The `doctor` handler: the bot token, or a clean exit; then cmdDoctor —
/// the full diagnosis on stdout, exit 1 unless every scope is there.
pub fn run(ready: &Ready, _argv: &Argv) -> ! {
    let Some(bot) = ready.bot_token.clone() else {
        out::err("Error: slack doctor checks the bot token, but no xoxb- token was found.\n  Set SLACK_BOT_TOKEN=xoxb-... in ~/.config/slack-cli/.env (or your shell).");
        out::exit(1)
    };
    let Ok(api) = Api::new(&ready.cfg) else { out::hand_back() };
    match diagnose(&api, &bot) {
        Ok(d) => {
            for line in format_diagnosis(&d, false) {
                out::out(&line);
            }
            out::exit(if d.ok { 0 } else { 1 })
        }
        Err(Fail::HandBack) => out::hand_back(),
        Err(e) => cli::fail(&e.message()),
    }
}
