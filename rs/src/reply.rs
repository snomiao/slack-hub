//! `slack reply [dest] [message]`: the yargs command's handler (ts/cli.ts),
//! resolveReplyTarget, and ts/scope.ts applyPrefix — then runSend
//! (rs/src/send.rs) to `<channel>:<thread ts>`, as the TypeScript does.
//!
//! The destination is an alias, a permalink (its thread), `#chan:<ts>` or a
//! bare ts in the scope's `channel`, and/or `--to`'s message, which must sit
//! in the same thread unless `--any-thread`. In a scope with
//! `restrict_to_subscriptions`, the thread must be one of its subscriptions
//! and `--prefix`/`--as-bot` are refused. The scope's `prefix` (or
//! `--prefix`) is put in front of the text, once.

use crate::config::Config;
use crate::middleware::Ready;
use crate::send::{self, Code, Opts, Stop};
use crate::settings::{self, Scope, Settings};
use crate::yargs::Argv;
use crate::{api::Api, js, out, resolve, target};
use serde_json::Value;

/// `prefix` as `/^\[([^\]@\s]+)\]$/` reads it: the lane of a `[lane]`.
pub fn lane_of(p: &str) -> Option<&str> {
    let inner = p.strip_prefix('[')?.strip_suffix(']')?;
    (!inner.is_empty() && !inner.chars().any(|c| c == ']' || c == '@' || js::is_space(c))).then_some(inner)
}

/// The length of the lane tag `^\s*\[<lane>(?:@[a-z0-9-]{1,16})?\][ \t]*`
/// at the start of `s` (`\s*` only when `leading_space`); `None` when there
/// is none.
pub fn lane_tag(s: &str, lane: &str, leading_space: bool) -> Option<usize> {
    let start = if leading_space { s.trim_start_matches(js::is_space) } else { s };
    let rest = start.strip_prefix('[')?.strip_prefix(lane)?;
    let rest = match rest.strip_prefix('@') {
        Some(host) => {
            let k = host.bytes().take_while(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-').count();
            if !(1..=16).contains(&k) {
                return None;
            }
            &host[k..]
        }
        None => rest,
    };
    let rest = rest.strip_prefix(']')?;
    Some(s.len() - rest.trim_start_matches([' ', '\t']).len())
}

/// ts/scope.ts applyPrefix: the prefix in front of the text, once — a
/// `[lane]` replaces any `[lane]`/`[lane@host]` tag the text starts with,
/// another prefix is not repeated; `""` when nothing but the prefix is left.
pub fn apply_prefix(text: &str, prefix: Option<&str>) -> String {
    let p = js::trim(prefix.unwrap_or(""));
    if p.is_empty() {
        return text.to_string();
    }
    let body: &str = if let Some(lane) = lane_of(p) {
        match lane_tag(text, lane, true) {
            Some(n) => &text[n..],
            None => text,
        }
    } else {
        let start = text.trim_start_matches(js::is_space);
        match start.strip_prefix(p) {
            Some(rest) => rest.trim_start_matches([' ', '\t']),
            None => text,
        }
    };
    if js::trim(body).is_empty() {
        String::new()
    } else {
        format!("{p} {body}")
    }
}

/// Is `channel`'s thread `thread_ts` one of the scope's subscriptions
/// (a channel subscription takes every thread)?
fn subscribed(scope: &Scope, channel: &str, thread_ts: &str) -> Result<bool, Stop> {
    let aliases = settings::list_aliases(scope).map_err(settings_stop)?;
    Ok(aliases.iter().any(|a| a.sub.channel == channel && a.sub.thread_ts.as_deref().is_none_or(|t| t == thread_ts)))
}

/// A settings error as the TypeScript throws it.
pub fn settings_stop(f: settings::Fail) -> Stop {
    match f {
        settings::Fail::HandBack => Stop::HandBack,
        settings::Fail::Error(m) => Stop::Error(m),
    }
}

/// ts/cli.ts resolveReplyTarget: the channel and thread to post in, or
/// (`Ok(Err)`) the refusal (exit 2): nothing was sent.
#[allow(clippy::too_many_arguments)]
pub fn resolve_reply_target(
    api: &Api,
    cfg: &Config,
    token: &str,
    cookie: Option<&str>,
    scope: &Scope,
    settings: &Settings,
    dest: Option<&str>,
    to: Option<&str>,
    any_thread: bool,
) -> Result<Result<(String, String), String>, Stop> {
    let mut channel: Option<String> = None;
    let mut thread_ts: Option<String> = None;
    if let Some(dest) = dest.filter(|d| !d.is_empty()) {
        if target::parse_slack_permalink(dest).is_some() {
            let place = send::message_place(api, cfg, token, dest, cookie)?;
            channel = Some(place.channel);
            thread_ts = Some(place.root);
        } else {
            let mut p = send::target_thread(cfg, dest)?;
            if p.ts.as_deref().is_none_or(str::is_empty) && target::is_slack_ts(dest) {
                let Some(c) = &settings.channel else {
                    return Ok(Err(format!("a bare ts needs a channel: set `channel` in .slack-hub/settings.yml, or pass #chan:{dest}")));
                };
                p = target::Ref { r#ref: c.clone(), ts: Some(dest.to_string()) };
            }
            let Some(ts) = p.ts.filter(|t| !t.is_empty()) else {
                return Ok(Err(format!("\"{dest}\" is not a thread — reply only posts in threads. For a top-level post use `slack send`.")));
            };
            channel = Some(resolve::resolve_channel(api, token, &p.r#ref, cookie)?);
            thread_ts = Some(ts);
        }
    }
    if let Some(to) = to.filter(|t| !t.is_empty()) {
        let answered = send::message_place(api, cfg, token, to, cookie)?;
        match &channel {
            None => {
                channel = Some(answered.channel.clone());
                thread_ts = Some(answered.root.clone());
            }
            Some(c) if !any_thread => {
                if let Some(why) = send::thread_mismatch(c, thread_ts.as_deref().filter(|t| !t.is_empty()), &answered) {
                    return Ok(Err(why));
                }
            }
            Some(_) => {}
        }
    }
    let (Some(channel), Some(thread_ts)) = (channel.filter(|c| !c.is_empty()), thread_ts.filter(|t| !t.is_empty())) else {
        return Ok(Err("reply needs a destination (alias, permalink, #chan:<ts>) or --to <permalink>".into()));
    };
    if settings.restrict_to_subscriptions && !subscribed(scope, &channel, &thread_ts)? {
        return Ok(Err(format!("{channel} thread {thread_ts} is not one of {}'s subscriptions (restrict_to_subscriptions)", scope.dir)));
    }
    Ok(Ok((channel, thread_ts)))
}

/// A string option read as `argv[key]`: `Ok(None)` when absent (or
/// `undefined`), `Err(())` for a value that is not a string (an option given
/// twice), which the TypeScript would carry on with as it is.
fn opt_str(argv: &Argv, key: &str) -> Result<Option<String>, ()> {
    match argv.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err(()),
    }
}

/// The `reply` handler.
pub fn run(ready: &Ready, argv: &Argv) -> ! {
    let hand_back = || -> ! { send::hand_back() };
    let args = send::process_args();
    let (Ok(mut dest), Ok(mut message), Ok(to)) = (opt_str(argv, "dest"), opt_str(argv, "message"), opt_str(argv, "to")) else { hand_back() };
    // stdin can be put back for the JavaScript only on Unix.
    if cfg!(not(unix)) && args.iter().any(|a| a == "-") {
        hand_back();
    }
    let to = to.filter(|t| !t.is_empty());
    // `slack reply --to <link> 'text'`: the one positional is the text.
    if to.is_some() && message.is_none() {
        message = dest.take();
    }
    if crate::escapes::is_stdin_arg(message.as_deref(), &args) {
        message = Some(crate::escapes::stdin_text());
    }
    let Some(message) = message.filter(|m| !js::trim(m).is_empty()) else {
        out::err("Error: message is empty");
        out::exit(1)
    };
    if dest.as_deref().is_none_or(str::is_empty) && to.is_none() {
        out::err("Error: reply needs a destination (alias, permalink, #chan:<ts>) or --to <permalink>");
        out::exit(2);
    }
    let cfg = &ready.cfg;
    let Some(token) = ready.token.clone() else { hand_back() };
    ready.tok();
    let cookie = ready.cookie.clone();
    let thrown = |e: Stop| -> ! {
        match e {
            Stop::HandBack => hand_back(),
            Stop::Error(m) => crate::cli::fail(&m),
        }
    };
    let scope = settings::find_scope(cfg).map_err(settings_stop).unwrap_or_else(|e| thrown(e));
    let settings = settings::read_settings(&scope).map_err(settings_stop).unwrap_or_else(|e| thrown(e));
    let Ok(api) = Api::new(cfg) else { hand_back() };
    let any_thread = js::truthy(argv.get("any-thread"));
    let (channel, thread_ts) = match resolve_reply_target(&api, cfg, &token, cookie.as_deref(), &scope, &settings, dest.as_deref(), to.as_deref(), any_thread) {
        Ok(Ok(w)) => w,
        Ok(Err(why)) => {
            out::err(&format!("Error: {why}"));
            out::exit(2)
        }
        Err(e) => send::fail(e),
    };
    // A restricted scope's prefix is its owner's: overriding it would let a
    // lane post as another.
    let prefix_given = !matches!(argv.get("prefix"), None | Some(Value::Null));
    let as_bot_arg = argv.get("as-bot").filter(|v| !v.is_null());
    if settings.restrict_to_subscriptions && (prefix_given || as_bot_arg.is_some_and(|v| *v != Value::Bool(settings.as_bot.unwrap_or(false)))) {
        out::err(&format!("Error: {} is restricted: who it posts as (prefix, as_bot) comes from settings.yml; --prefix / --as-bot are refused", scope.dir));
        out::exit(2);
    }
    let prefix = match argv.get("prefix") {
        None | Some(Value::Null) => settings.prefix.clone(),
        Some(Value::String(p)) => Some(p.clone()),
        Some(_) => hand_back(),
    };
    let text = apply_prefix(&message, prefix.as_deref());
    if js::trim(&text).is_empty() {
        out::err("Error: message is empty (only the prefix)");
        out::exit(1);
    }
    let code = match argv.get("code") {
        Some(Value::String(c)) if !c.is_empty() => Some(Code { text: c.clone(), matchable: true }),
        Some(v @ Value::Array(_)) => Some(Code { text: js::to_string(Some(v)), matchable: false }),
        v if js::truthy(v) => hand_back(),
        _ => None,
    };
    let as_bot = match as_bot_arg {
        Some(v) => js::truthy(Some(v)),
        None => settings.as_bot.unwrap_or(false),
    };
    let o = Opts {
        target: format!("{channel}:{thread_ts}"),
        message: text,
        code,
        allow_url_adjacent: argv.get("allow-url-adjacent") == Some(&Value::Bool(true)),
        fix_urls: js::truthy(argv.get("fix-urls")),
        channel_id: None,
        user_id: None,
        as_bot,
        broadcast: js::truthy(argv.get("broadcast")),
        mentions: argv.get("mentions") != Some(&Value::Bool(false)),
        to: None,
        json: js::truthy(argv.get("json")),
        any_thread: false,
    };
    send::run_send(ready, &o, &args)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Each expectation is what bun 1.4 gives for ts/scope.ts applyPrefix.
    #[test]
    fn prefixes() {
        assert_eq!(apply_prefix("hello", None), "hello");
        assert_eq!(apply_prefix("hello", Some("  ")), "hello");
        assert_eq!(apply_prefix("hello", Some("[ops]")), "[ops] hello");
        assert_eq!(apply_prefix("[ops] hello", Some("[ops]")), "[ops] hello");
        assert_eq!(apply_prefix("  [ops@mac-1]\t hello", Some(" [ops] ")), "[ops] hello");
        assert_eq!(apply_prefix("[ops@MAC] hello", Some("[ops]")), "[ops] [ops@MAC] hello");
        assert_eq!(apply_prefix("[ops@abcdefghijklmnopq] x", Some("[ops]")), "[ops] [ops@abcdefghijklmnopq] x");
        assert_eq!(apply_prefix("[ops]", Some("[ops]")), "");
        assert_eq!(apply_prefix("[o.p+s] x", Some("[o.p+s]")), "[o.p+s] x");
        assert_eq!(apply_prefix("bot: x", Some("bot:")), "bot: x");
        assert_eq!(apply_prefix("  bot:\t x", Some("bot:")), "bot: x");
        assert_eq!(apply_prefix("bot:", Some("bot:")), "");
        assert_eq!(apply_prefix("x", Some("[a b]")), "[a b] x");
        assert_eq!(apply_prefix("\u{3000}[ops]\u{a0}x", Some("[ops]")), "[ops] \u{a0}x");
        assert_eq!(apply_prefix("[[x] y", Some("[[x]")), "[[x] y");
        assert_eq!(lane_of("[[x]"), Some("[x"));
        assert_eq!(lane_of("[a@b]"), None);
        assert_eq!(lane_of("[]"), None);
    }
}
