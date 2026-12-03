//! `slack delete <target>`: the yargs command's handler and cmdDelete
//! (ts/cli.ts) — the message read back for the confirm gate, then
//! chat.delete — and asBotTarget, which `edit`/`tick` share: under
//! `--as-bot`, an `@handle` target is the bot's DM with that person.
//!
//! Errors from here reach yargs' `.fail` in the TypeScript: their message as
//! it is (no friendlySlackError), exit 1.

use crate::api::{Api, Fail};
use crate::config::Config;
use crate::gate::{self, SelfId};
use crate::middleware::Ready;
use crate::send::{Code, Stop};
use crate::yargs::Argv;
use crate::{cli, js, msgfmt, newlines, out, resolve, target};
use serde_json::Value;

/// A string option read as `if (argv[key]) args.x = argv[key]`: `Ok(None)`
/// when falsy, `Err` (hand back) for a truthy value that is not a string.
pub fn truthy_str(argv: &Argv, key: &str) -> Result<Option<String>, Stop> {
    match argv.get(key) {
        Some(Value::String(s)) if !s.is_empty() => Ok(Some(s.clone())),
        v if js::truthy(v) => Err(Stop::HandBack),
        _ => Ok(None),
    }
}

/// `--code` as the handlers keep it (only when truthy): a string, or the
/// array yargs makes of a repeated option, which never equals a code.
pub fn code_of(argv: &Argv) -> Result<Option<Code>, Stop> {
    match argv.get("code") {
        Some(Value::String(c)) if !c.is_empty() => Ok(Some(Code { text: c.clone(), matchable: true })),
        Some(v @ Value::Array(_)) => Ok(Some(Code { text: js::to_string(Some(v)), matchable: false })),
        v if js::truthy(v) => Err(Stop::HandBack),
        _ => Ok(None),
    }
}

/// Does `--code` confirm `expected`?
pub fn confirms(code: Option<&Code>, expected: &str) -> bool {
    code.is_some_and(|c| c.matchable && c.text == expected)
}

/// A thrown error, as yargs' `.fail` reports it: its message, exit 1.
pub fn thrown(e: Stop) -> ! {
    match e {
        Stop::HandBack => out::hand_back(),
        Stop::Error(m) => cli::fail(&m),
    }
}

/// The bot token, or the TypeScript's clean exit when there is none.
pub fn require_bot_token(ready: &Ready) -> String {
    match ready.bot_token.clone() {
        Some(b) => b,
        None => {
            out::err("Error: --as-bot needs a bot token, but no xoxb- token was found.\n  Set SLACK_BOT_TOKEN=xoxb-... in ~/.config/slack-cli/.env (or your shell).");
            out::exit(1)
        }
    }
}

/// ts/cli.ts asBotTarget: the bot token, and for an `@handle` target (no
/// `--channel-id`) the bot's DM with that person — the handle resolved on the
/// user token, the DM opened (conversations.open, a write) on the bot's.
pub fn as_bot_target(api: &Api, ready: &Ready, target_s: &str, known_channel_id: Option<&str>) -> Result<(String, Option<String>), Stop> {
    // `asBotTarget(args.target, tok(argv), …)`: the user token first.
    ready.tok();
    let bot = require_bot_token(ready);
    if known_channel_id.is_some_and(|c| !c.is_empty()) {
        return Ok((bot, None));
    }
    let r = target::split_ref_ts(target_s).map_err(Stop::Error)?.r#ref;
    if !r.starts_with('@') {
        return Ok((bot, None));
    }
    let Some(user_token) = ready.token.as_deref() else { return Err(Stop::HandBack) };
    let dm = resolve::resolve_user_id(api, user_token, &r, ready.cookie.as_deref()).and_then(|u| resolve::open_dm(api, &bot, &u, None));
    match dm {
        Ok(c) => Ok((bot, Some(c))),
        Err(Fail::HandBack) => Err(Stop::HandBack),
        Err(e) => {
            out::err(&format!(
                "Error: could not resolve {} to the bot's DM.\n  {}\n  Tip: pass the message permalink, or --channel-id <D…>, to skip the lookup.",
                gate::strip_terminal_controls(&r),
                e.message()
            ));
            out::exit(1)
        }
    }
}

/// selfIdentity: authScopes for the acting token; `None` when it fails.
pub fn self_identity(api: &Api, token: &str, cookie: Option<&str>) -> Result<Option<SelfId>, Stop> {
    match api.auth_scopes(token, cookie) {
        Ok(a) => Ok(Some(SelfId::from_values(&a.user_id, &a.user, &a.bot_id, &a.team).ok_or(Stop::HandBack)?)),
        Err(Fail::HandBack) => Err(Stop::HandBack),
        Err(_) => Ok(None),
    }
}

/// The message at `ts`, as cmdEdit/cmdDelete find it: conversations.replies
/// (limit 1, line breaks repaired) and the message whose `String(ts)` is
/// `ts`; `None` when it is not there.
pub fn original(api: &Api, token: &str, channel: &str, ts: &str, cookie: Option<&str>) -> Result<Option<Value>, Stop> {
    let mut resp = api.get(token, "conversations.replies", &[("channel", channel), ("ts", ts), ("limit", "1")], cookie)?;
    newlines::repair_messages(&mut resp).map_err(|_| Stop::HandBack)?;
    Ok(js::array(js::get(Some(&resp), "messages")).iter().find(|m| js::to_string(js::get(Some(m), "ts")) == ts).cloned())
}

/// The target must carry a message ts: splitRefTs, or the TypeScript's exit 2.
pub fn ref_and_ts(target_s: &str) -> Result<(String, String), Stop> {
    let r = target::split_ref_ts(target_s).map_err(Stop::Error)?;
    match r.ts.filter(|t| !t.is_empty()) {
        Some(ts) => Ok((r.r#ref, ts)),
        None => {
            out::err("Error: target must embed a message ts (e.g. #chan:2026-05-11T06:01:04.000100 or a Slack permalink URL)");
            out::exit(2)
        }
    }
}

struct Args {
    target: String,
    code: Option<Code>,
    channel_id: Option<String>,
    cookie: Option<String>,
    as_bot: bool,
}

/// cmdDelete.
fn cmd_delete(api: &Api, cfg: &Config, token: &str, a: &Args) -> Result<(), Stop> {
    let cookie = a.cookie.as_deref();
    let (r, ts) = ref_and_ts(&a.target)?;
    let channel_id = match &a.channel_id {
        Some(c) => c.clone(),
        None => resolve::resolve_channel(api, token, &r, cookie)?,
    };
    let Some(original) = original(api, token, &channel_id, &ts, cookie)? else {
        out::err(&format!("Message not found at ts={ts} in channel {channel_id}"));
        out::exit(1)
    };
    let original_text = gate::string(Some(&original), "text").unwrap_or("").to_string();
    let me = self_identity(api, token, cookie)?;
    let code = gate::safety_code(&[&channel_id, &ts, &original_text, me.as_ref().map_or("", |s| s.user_id.as_str())]);
    if !confirms(a.code.as_ref(), &code) {
        let dest = gate::dest_label(api, token, &channel_id, &r, cookie);
        let mut lines = vec!["--- Deleting message -------------------------".to_string(), gate::from_line(me.as_ref(), a.as_bot, None)];
        lines.push(format!("  → {dest} at {}", msgfmt::slack_ts_to_iso(&ts)));
        lines.extend(original_text.split('\n').map(|l| format!("  {l}")));
        lines.push("---------------------------------------------".into());
        let clock = gate::clock_line(cfg, crate::quiet::now_ms(), None)?;
        gate::require_code(a.code.as_ref().map(|c| c.text.as_str()), &code, &lines, clock.as_deref());
    }
    out::commit_write("chat.delete");
    api.post(token, "chat.delete", &serde_json::json!({ "channel": channel_id, "ts": ts }), cookie)?;
    out::out(&format!("✓ Deleted (ts: {ts})"));
    Ok(())
}

/// The `delete` handler.
pub fn run(ready: &Ready, argv: &Argv) -> ! {
    let Some(target_s) = argv.str("target").map(str::to_string) else { out::hand_back() };
    let (code, channel_id) = match (code_of(argv), truthy_str(argv, "channel-id")) {
        (Ok(c), Ok(ch)) => (c, ch),
        _ => out::hand_back(),
    };
    let cfg = &ready.cfg;
    let Ok(api) = Api::new(cfg) else { out::hand_back() };
    let mut a = Args { target: target_s, code, channel_id, cookie: None, as_bot: false };
    let token = if js::truthy(argv.get("as-bot")) {
        let (bot, dm) = as_bot_target(&api, ready, &a.target, a.channel_id.as_deref()).unwrap_or_else(|e| thrown(e));
        if a.channel_id.is_none() {
            a.channel_id = dm;
        }
        a.as_bot = true;
        bot
    } else {
        let Some(t) = ready.token.clone() else { out::hand_back() };
        ready.tok();
        a.cookie = ready.cookie.clone().filter(|c| !c.is_empty());
        t
    };
    match cmd_delete(&api, cfg, &token, &a) {
        Ok(()) => out::exit(0),
        Err(e) => thrown(e),
    }
}
