//! `slack read [target]` (alias `msgs`): the inline handler of ts/cli.ts's
//! `read` command and what it calls.
//!
//! - an alias (`slack alias ls`) of a thread: cmdThread with `--limit` at
//!   least 100 (rs/src/thread.rs);
//! - an alias of a channel, or any other target: cmdMsgsTarget, the
//!   channel's history oldest first (or a permalink's thread), optionally
//!   only what awaits your answer (`--unreplied`), as message lines or jsonl;
//! - no target: cmdMsgs, the last words of your ten most recently updated
//!   conversations. It takes none of the options (and no `-w` cookie).
//!
//! tests/parity/read.test.ts holds the proof.

use crate::api::{Api, Fail};
use crate::cache::Cache;
use crate::channel::{list_conversations, record, sort_desc_by_number};
use crate::cli;
use crate::conversations::{history, records, replies};
use crate::middleware::Ready;
use crate::msgfmt::{self, Fmt};
use crate::thread::{self, Format};
use crate::yargs::Argv;
use crate::{js, out, resolve, settings, target, writers};
use serde_json::Value;

struct Opts {
    /// `argv.target` when it is truthy.
    target: Option<String>,
    /// `argv.limit` as it is (see `cli::num`).
    limit: Value,
    jsonl: bool,
    unreplied: bool,
}

/// The handler's argv. `argv.json ? "jsonl" : argv.format`: the array of a
/// `--format` given twice is no "jsonl", so text. `None` only for a
/// workspace `cli::workspace` does not answer.
fn opts(argv: &Argv) -> Option<Opts> {
    cli::workspace(argv)?;
    Some(Opts {
        target: argv.str("target").filter(|t| !t.is_empty()).map(str::to_string),
        limit: cli::num(argv, "limit"),
        jsonl: cli::flag(argv, "json") || argv.str("format") == Some("jsonl"),
        unreplied: cli::flag(argv, "unreplied"),
    })
}

/// The handler.
pub fn run(ready: &Ready, argv: &Argv) -> ! {
    let Some(o) = opts(argv) else { out::hand_back() };
    let Some(target) = o.target.as_deref() else { cli::serve_as_it_goes(ready, |api, token, _cookie| cmd_msgs(api, token)) };
    // `slack read <alias>`: the thread (or channel) it names.
    let alias = match settings::lookup_alias(&ready.cfg, target) {
        Ok(a) => a,
        // Passed on from rs/src/settings.rs.
        Err(settings::Fail::HandBack) => out::hand_back(),
        Err(settings::Fail::Error(m)) => cli::fail(&m),
    };
    let format = if o.jsonl { Format::Jsonl } else { Format::Text };
    match alias {
        Some(a) => match a.sub.thread_ts.as_deref() {
            Some(ts) => {
                // Math.max(argv.limit, 100)
                let n = js::to_number(Some(&o.limit));
                let limit = js::num_to_string(if n.is_nan() { n } else { n.max(100.0) });
                cli::serve(ready, |api, token, cookie| thread::cmd_thread(api, token, &a.sub.channel, ts, &limit, format, cookie, None))
            }
            None => cli::serve(ready, |api, token, cookie| cmd_msgs_target(api, token, &a.sub.channel, &o, cookie)),
        },
        None => cli::serve(ready, |api, token, cookie| cmd_msgs_target(api, token, target, &o, cookie)),
    }
}

/// ts/cli.ts filterUnreplied: the messages whose last word (a thread's
/// newest reply) is not `self_id`'s.
fn filter_unreplied(api: &Api, token: &str, channel: &str, msgs: Vec<Value>, self_id: &Value, cookie: Option<&str>) -> Result<Vec<Value>, Fail> {
    let mut out = Vec::new();
    for m in msgs {
        let replies_n = js::to_number(js::coalesce(js::get(Some(&m), "reply_count"), Some(&Value::from(0))));
        let last = match js::get(Some(&m), "ts") {
            Some(Value::String(ts)) if replies_n > 0.0 => records(&replies(api, token, channel, ts, "200", cookie)?).pop(),
            _ => None,
        };
        let last_user = js::get(Some(last.as_ref().unwrap_or(&m)), "user");
        if !js::strict_eq(last_user, Some(self_id)) {
            out.push(m);
        }
    }
    Ok(out)
}

/// ts/cli.ts cmdMsgsTarget.
fn cmd_msgs_target(api: &Api, token: &str, target: &str, o: &Opts, cookie: Option<&str>) -> Result<Vec<String>, Fail> {
    let limit = js::to_string(Some(&o.limit));
    let parsed = target::parse_slack_permalink(target);
    let channel = resolve::resolve_channel(api, token, target, cookie)?;
    let mut msgs = match parsed.and_then(|p| p.thread_ts) {
        Some(thread_ts) => records(&replies(api, token, &channel, &thread_ts, &limit, cookie)?),
        None => {
            let mut m = records(&history(api, token, &channel, &limit, cookie)?);
            m.reverse();
            m
        }
    };
    if o.unreplied {
        // ts/slack.ts authTest: `user_id ?? ""`.
        let me = api.get(token, "auth.test", &[], cookie)?;
        let self_id = js::coalesce(js::get(Some(&me), "user_id"), None).cloned().unwrap_or_else(|| Value::String(String::new()));
        msgs = filter_unreplied(api, token, &channel, msgs, &self_id, cookie)?;
    }
    if o.jsonl {
        return Ok(msgs.iter().map(|m| js::stringify(&writers::slim_msg(m))).collect());
    }
    cli::check_mentions(&msgs);
    let mut fmt = Fmt::new(api, Cache::new(api.cfg().home().join(".config/slack-cli/cache.json")));
    Ok(msgs.iter().map(|m| fmt.line(token, m, None, cookie)).collect())
}

/// ts/cli.ts cmdMsgs: for each of the ten most recently updated
/// conversations you are in, its last three messages with text (no
/// subtype, not starting with a mention), first lines only. No cookie is
/// passed anywhere: a desktop token gets resolveCookie()'s.
fn cmd_msgs(api: &Api, token: &str) -> Result<(), Fail> {
    let mut channels: Vec<Value> = list_conversations(api, token, None)?.iter().map(record).filter(|c| js::get(Some(c), "is_member") == Some(&Value::Bool(true))).collect();
    sort_desc_by_number(&mut channels, |c| js::to_number(js::coalesce(js::get(Some(c), "updated"), Some(&Value::from(0)))));
    channels.truncate(10);
    let mut fmt = Fmt::new(api, Cache::new(api.cfg().home().join(".config/slack-cli/cache.json")));
    for ch in &channels {
        let ch = Some(ch);
        let id = js::to_string(js::coalesce(js::get(ch, "id"), Some(&Value::String(String::new()))));
        let name = match (js::get(ch, "name"), js::get(ch, "user")) {
            (Some(Value::String(n)), _) => n.clone(),
            (_, Some(Value::String(u))) => u.clone(),
            _ => id.clone(),
        };
        let hist = history(api, token, &id, "5", None)?;
        let mut msgs: Vec<Value> = records(&hist)
            .into_iter()
            .filter(|m| js::get(Some(m), "subtype").is_none_or(Value::is_null))
            .filter(|m| {
                let t = js::get(Some(m), "text").and_then(Value::as_str).unwrap_or("");
                !t.is_empty() && !t.starts_with("<@")
            })
            .take(3)
            .collect();
        msgs.reverse();
        if msgs.is_empty() {
            continue;
        }
        out::out_held(&format!("-- #{name} --------------------------------"));
        for m in &msgs {
            let who = fmt.display_user(token, m);
            let raw = js::get(Some(m), "text").and_then(Value::as_str).unwrap_or("").split('\n').next().unwrap_or("").to_string();
            // Passed on from rs/src/msgfmt.rs, which answers every id.
            if !msgfmt::mentions_safe(&raw) {
                return Err(Fail::HandBack);
            }
            let text = fmt.resolve_mentions(token, &raw, None);
            out::out_held(&format!("  {who}: {text}"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::opts;
    use crate::js;
    use crate::yargs::handler_argv;

    #[test]
    fn values() {
        let p = |a: &[&str]| handler_argv(&[&["read"], a].concat()).and_then(|argv| opts(&argv));
        let o = p(&[]).unwrap();
        assert_eq!((o.target, js::to_string(Some(&o.limit)), o.jsonl, o.unreplied), (None, "20".into(), false, false));
        assert_eq!(p(&[""]).unwrap().target, None);
        let o = p(&["#general", "-n", "5", "--format", "jsonl", "--unreplied"]).unwrap();
        assert_eq!((o.target.as_deref(), js::to_string(Some(&o.limit)), o.jsonl, o.unreplied), (Some("#general"), "5".into(), true, true));
        assert!(p(&["x", "--json"]).unwrap().jsonl);
        assert_eq!(js::to_string(Some(&p(&["x", "-n", "1", "-n", "2"]).unwrap().limit)), "1,2");
        assert!(!p(&["x", "--format", "text", "--format", "jsonl"]).unwrap().jsonl);
    }
}
