//! `slack react <target> <emoji>`: the yargs command's handler and cmdReact
//! (ts/cli.ts). No confirm gate: a reaction is reversible (`--remove`).
//! Errors are worded by friendlySlackError (already_reacted, no_reaction,
//! invalid_name, …), exit 1.

use crate::api::Api;
use crate::delete::{ref_and_ts, truthy_str};
use crate::middleware::Ready;
use crate::send::{self, Stop};
use crate::yargs::Argv;
use crate::{js, out, resolve};
use serde_json::json;

/// `emoji.replace(/^:|:$/g, "")`: one colon off each end.
pub fn shortcode(emoji: &str) -> &str {
    let e = emoji.strip_prefix(':').unwrap_or(emoji);
    e.strip_suffix(':').unwrap_or(e)
}

/// cmdReact.
fn cmd_react(api: &Api, token: &str, target_s: &str, emoji: &str, remove: bool, channel_id: Option<&str>, cookie: Option<&str>) -> Result<(), Stop> {
    let (r, ts) = ref_and_ts(target_s)?;
    let emoji = shortcode(emoji);
    let channel_id = match channel_id {
        Some(c) => c.to_string(),
        None => resolve::resolve_channel(api, token, &r, cookie)?,
    };
    let method = if remove { "reactions.remove" } else { "reactions.add" };
    out::commit_write(method);
    if remove {
        api.post(token, method, &json!({ "channel": channel_id, "timestamp": ts, "name": emoji }), cookie)?;
    } else {
        api.reaction_add(token, &channel_id, &json!(ts), emoji, cookie)?;
    }
    if remove {
        out::out(&format!("✓ Removed :{emoji}: (ts: {ts})"));
    } else {
        out::out(&format!("✓ Reacted :{emoji}: (ts: {ts})"));
    }
    Ok(())
}

/// The `react` handler.
pub fn run(ready: &Ready, argv: &Argv) -> ! {
    let (Some(target_s), Some(emoji)) = (argv.str("target"), argv.str("emoji")) else { out::hand_back() };
    let Ok(channel_id) = truthy_str(argv, "channel-id") else { out::hand_back() };
    let Some(token) = ready.token.as_deref() else { out::hand_back() };
    ready.tok();
    let cookie = ready.cookie.clone().filter(|c| !c.is_empty());
    let Ok(api) = Api::new(&ready.cfg) else { out::hand_back() };
    match cmd_react(&api, token, target_s, emoji, js::truthy(argv.get("remove")), channel_id.as_deref(), cookie.as_deref()) {
        Ok(()) => out::exit(0),
        Err(e) => send::fail(e),
    }
}

#[cfg(test)]
mod tests {
    use super::shortcode;

    #[test]
    fn colons() {
        assert_eq!(shortcode(":eyes:"), "eyes");
        assert_eq!(shortcode("eyes"), "eyes");
        assert_eq!(shortcode(":"), "");
        assert_eq!(shortcode("::"), "");
        assert_eq!(shortcode(":::"), ":");
        assert_eq!(shortcode("a:b:"), "a:b");
    }
}
