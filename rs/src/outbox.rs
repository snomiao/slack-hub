//! A scope's outbox: replies queued as files (ts/inbox.ts addOutbox,
//! listOutbox, recordSent, recordFailure) and the commands over it,
//! `slack outbox add`, `outbox ls` and `outbox flush` (ts/cli.ts 6984-7079).
//! Each is a `Native::Handler`.
//!
//! `add` writes `outbox/<ISO time, : and . as ->-<pid>.yml` (`{to, text,
//! in_reply_to?}`) with the text redacted first (rs/src/redact.rs); `-` as
//! the message reads stdin. `flush` resolves every queued reply as `reply`
//! does (resolveReplyTarget, the scope's lane prefix, the URL guard), asks
//! for one `--code` for the whole batch, then posts each (chat.postMessage,
//! no metadata, no sent-log row) and moves it to `sent/` with its ts and
//! permalink, archiving the inbox entry it answers; a failure stays queued
//! with `attempts` and `error`.
//!
//! Everything that could make the binary hand back is decided before the
//! first change: the files, the redactions and the inbox that `flush` will
//! read and write are checked while it plans.

use crate::alias;
use crate::api::{self, Api};
use crate::config::Config;
use crate::inbox::{self, Listed};
use crate::middleware::Ready;
use crate::redact;
use crate::scope::{self, Fail};
use crate::send::{self, Post, Stop};
use crate::settings::{self, Scope, Settings};
use crate::yaml::{self, Js, Obj};
use crate::yargs::Argv;
use crate::{escapes, gate, js, js_fallback, out, resolve, target, urlguard};
use serde_json::Value;

/// `process.argv.slice(2)`: the arguments as given (`@who` included), less
/// the `--` bun drops when it comes right after the script.
fn raw_args() -> Vec<String> {
    let args: Vec<String> = std::env::args_os().skip(1).map(|a| a.to_string_lossy().into_owned()).collect();
    match args.first() {
        Some(a) if a == "--" => args[1..].to_vec(),
        _ => args,
    }
}

/// `Bun.YAML.stringify(v, null, 2) + "\n"`.
fn yaml_file(o: &Obj) -> String {
    format!("{}\n", yaml::stringify(&Js::Obj(o.clone())))
}

/// `path.slice(path.lastIndexOf("/") + 1)`.
fn base_name(path: &str) -> &str {
    &path[path.rfind('/').map_or(0, |i| i + 1)..]
}

/// ts/inbox.ts listOutbox: outbox/*.yml holding a string `to` and `text`, by name.
pub fn list_outbox(scope: &Scope) -> Result<Vec<Listed>, Fail> {
    inbox::list_dir(&settings::join(&scope.dir, "outbox"), &["to", "text"])
}

// ─────────────────────────────── outbox add ───────────────────────────────

/// Windows: node's `path.join` writes `\`, which the paths here (made with
/// settings::join) do not; the JavaScript answers there.
fn windows() {
    if cfg!(windows) {
        out::hand_back()
    }
}

pub fn add(ready: &Ready, argv: &Argv) -> ! {
    windows();
    let (Ok(Some(dest)), Ok(Some(message))) = (alias::string(argv, "dest"), alias::string(argv, "message")) else { out::hand_back() };
    let Ok(in_reply_to) = alias::string(argv, "in-reply-to") else { out::hand_back() };
    let stdin = escapes::is_stdin_arg(Some(&message), &raw_args());
    // stdin can be put back for the JavaScript only on Unix.
    if stdin && cfg!(not(unix)) {
        out::hand_back()
    }
    let text = if stdin { escapes::stdin_text() } else { message };
    let answer = js_fallback::attempt(|| match cmd_add(ready, &dest, &text, in_reply_to.filter(|r| !r.is_empty())) {
        Ok(code) => Ok(code),
        Err(Fail::HandBack) => Err(js_fallback::HandBack),
        Err(Fail::Error(m) | Fail::Restricted(m)) => {
            out::err(&m);
            Ok(1)
        }
    });
    match answer {
        Some(code) => out::exit(code),
        None => {
            if !escapes::give_back_stdin() {
                out::err("slack: stdin was read and cannot be given back; run the command again with SLACK_HUB_NO_NATIVE=1");
                out::exit(1)
            }
            out::hand_back()
        }
    }
}

/// `outbox add`: the reply queued, redacted (ts/inbox.ts addOutbox).
fn cmd_add(ready: &Ready, dest: &str, text: &str, in_reply_to: Option<String>) -> Result<i32, Fail> {
    if js::trim(text).is_empty() {
        out::err("Error: message is empty");
        return Ok(1);
    }
    let scope = settings::find_scope(&ready.cfg)?;
    let name = format!("{}-{}.yml", scope::now_iso().replace([':', '.'], "-"), std::process::id());
    let file = settings::join(&settings::join(&scope.dir, "outbox"), &name);
    // Redacted before it is written: a secret never reaches the disk, nor,
    // then, Slack.
    let r = redact::redact(text, &[]).map_err(|_| Fail::HandBack)?;
    let mut e = Obj::default();
    e.set("to".into(), Js::Str(dest.to_string()));
    e.set("text".into(), Js::Str(r.text));
    if let Some(irt) = in_reply_to {
        e.set("in_reply_to".into(), Js::Str(irt));
    }
    scope::atomic_write(&file, &yaml_file(&e))?;
    if !r.kinds.is_empty() {
        out::err(&format!("⚠ redacted before queueing: {}", r.kinds.join(", ")));
    }
    out::out(&file);
    Ok(0)
}

// ─────────────────────────────── outbox ls ───────────────────────────────

pub fn ls(ready: &Ready, _argv: &Argv) -> ! {
    windows();
    scope::serve(|| {
        let items = list_outbox(&settings::find_scope(&ready.cfg)?)?;
        let mut lines = Vec::new();
        for i in &items {
            let attempts = if inbox::truthy(i.entry.get("attempts")) {
                let error = match i.entry.get("error") {
                    None | Some(Js::Null) => String::new(),
                    Some(e) => e.js_string(),
                };
                format!("\tattempts={}\t{error}", i.text("attempts"))
            } else {
                String::new()
            };
            lines.push(format!("{}\t{}{attempts}", i.file, i.str("to")));
        }
        for l in lines {
            out::out(&l);
        }
        Ok(0)
    })
}

// ─────────────────────────────── outbox flush ───────────────────────────────

/// ts/scope.ts applyPrefix: the scope's prefix in front of the text, once.
/// A `[lane]` prefix replaces a `[lane]` or `[lane@host]` tag the text
/// starts with; another prefix is not repeated. `""` when nothing but the
/// prefix would be left.
fn apply_prefix(text: &str, prefix: Option<&str>) -> String {
    let p = js::trim(prefix.unwrap_or(""));
    if p.is_empty() {
        return text.to_string();
    }
    // `/^\[([^\]@\s]+)\]$/`: a lane.
    let lane = p.strip_prefix('[').and_then(|x| x.strip_suffix(']')).filter(|l| !l.is_empty() && !l.chars().any(|c| c == ']' || c == '@' || js::is_space(c)));
    let body: &str = match lane {
        Some(lane) => {
            // `^\s*\[<lane>(?:@[a-z0-9-]{1,16})?\][ \t]*` taken off the front.
            let tag = (|| {
                let rest = text.trim_start_matches(js::is_space).strip_prefix('[')?.strip_prefix(lane)?;
                let rest = match rest.strip_prefix('@') {
                    Some(host) => {
                        let n = host.bytes().take_while(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-').count();
                        if n == 0 {
                            return None;
                        }
                        // `{1,16}` then `]`: a longer run never meets the `]`.
                        if n > 16 {
                            return None;
                        }
                        &host[n..]
                    }
                    None => rest,
                };
                Some(rest.strip_prefix(']')?.trim_start_matches([' ', '\t']))
            })();
            tag.unwrap_or(text)
        }
        None => {
            let start = text.trim_start_matches(js::is_space);
            match start.strip_prefix(p) {
                Some(rest) => rest.trim_start_matches([' ', '\t']),
                None => text,
            }
        }
    };
    if js::trim(body).is_empty() {
        String::new()
    } else {
        format!("{p} {body}")
    }
}

/// ts/cli.ts resolveReplyTarget(token, cookie, scope, dest), as flush calls
/// it (no `--to`): the channel and thread a queued reply goes to, or
/// (`Ok(Err)`) why it cannot.
fn reply_target(api: &Api, cfg: &Config, token: &str, cookie: Option<&str>, scope: &Scope, settings: &Settings, dest: &str) -> Result<Result<(String, String), String>, Stop> {
    let mut place: Option<(String, String)> = None;
    if !dest.is_empty() {
        if target::parse_slack_permalink(dest).is_some() {
            let p = send::message_place(api, cfg, token, dest, cookie)?;
            place = Some((p.channel, p.root));
        } else {
            let mut p = send::target_thread(cfg, dest)?;
            if p.ts.as_deref().is_none_or(str::is_empty) && settings::is_ts(dest) {
                let Some(c) = &settings.channel else {
                    return Ok(Err(format!("a bare ts needs a channel: set `channel` in .slack-hub/settings.yml, or pass #chan:{dest}")));
                };
                p = target::Ref { r#ref: c.clone(), ts: Some(dest.to_string()) };
            }
            let Some(ts) = p.ts.filter(|t| !t.is_empty()) else {
                return Ok(Err(format!("\"{dest}\" is not a thread — reply only posts in threads. For a top-level post use `slack send`.")));
            };
            place = Some((resolve::resolve_channel(api, token, &p.r#ref, cookie)?, ts));
        }
    }
    let Some((channel, thread_ts)) = place.filter(|(c, t)| !c.is_empty() && !t.is_empty()) else {
        return Ok(Err("reply needs a destination (alias, permalink, #chan:<ts>) or --to <permalink>".into()));
    };
    if settings::is_restricted(scope).map_err(settings_stop)? {
        let aliases = settings::list_aliases(scope).map_err(settings_stop)?;
        if !aliases.iter().any(|a| a.sub.channel == channel && a.sub.thread_ts.as_deref().is_none_or(|t| t == thread_ts)) {
            return Ok(Err(format!("{channel} thread {thread_ts} is not one of {}'s subscriptions (restrict_to_subscriptions)", scope.dir)));
        }
    }
    Ok(Ok((channel, thread_ts)))
}

fn settings_stop(f: settings::Fail) -> Stop {
    match f {
        settings::Fail::HandBack => Stop::HandBack,
        settings::Fail::Error(m) => Stop::Error(m),
    }
}

/// One queued reply that will be sent.
struct Planned {
    item: Listed,
    channel: String,
    thread_ts: String,
    /// With the lane prefix: what posts.
    text: String,
    /// recordSent's redaction of the queued text.
    redacted: redact::Redacted,
}

pub fn flush(ready: &Ready, argv: &Argv) -> ! {
    windows();
    let answer = js_fallback::attempt(|| match plan_flush(ready, argv) {
        Ok(next) => Ok(next),
        Err(Fail::HandBack) => Err(js_fallback::HandBack),
        Err(Fail::Error(m) | Fail::Restricted(m)) => {
            out::err(&m);
            Ok(Next::Exit(1))
        }
    });
    match answer {
        None => out::hand_back(),
        Some(Next::Exit(code)) => out::exit(code),
        Some(Next::Gate { provided, expected, lines, clock }) => gate::require_code(provided.as_deref(), &expected, &lines, clock.as_deref()),
        Some(Next::Send(batch)) => send_batch(ready, *batch),
    }
}

/// What the plan says to do next.
enum Next {
    Exit(i32),
    /// The code is missing or wrong: the preview, and exit 1.
    Gate { provided: Option<String>, expected: String, lines: Vec<String>, clock: Option<String> },
    Send(Box<Batch>),
}

struct Batch {
    scope: Scope,
    plan: Vec<Planned>,
    token: String,
    cookie: Option<String>,
}

/// `outbox flush` up to its confirm gate: nothing is changed here.
fn plan_flush(ready: &Ready, argv: &Argv) -> Result<Next, Fail> {
    let cfg = &ready.cfg;
    let scope = settings::find_scope(cfg)?;
    let settings = settings::read_settings(&scope)?;
    let items = list_outbox(&scope)?;
    if items.is_empty() {
        out::err(&format!("nothing in {}/outbox", scope.dir));
        return Ok(Next::Exit(0));
    }
    let given = match argv.get("as-bot") {
        None | Some(Value::Null) => None,
        Some(Value::Bool(b)) => Some(*b),
        Some(_) => return Err(Fail::HandBack),
    };
    if settings::is_restricted(&scope)? && given.is_some_and(|b| b != settings.as_bot.unwrap_or(false)) {
        out::err(&format!("Error: {} is restricted: as_bot comes from settings.yml; --as-bot is refused", scope.dir));
        return Ok(Next::Exit(2));
    }
    let as_bot = given.or(settings.as_bot).unwrap_or(false);
    let code = alias::string(argv, "code")?;
    let Some(look_tok) = ready.token.clone() else { return Err(Fail::HandBack) };
    ready.tok();
    let look_ck = ready.cookie.clone();
    let (send_tok, send_ck) = if as_bot {
        let Some(b) = ready.bot_token.clone() else {
            out::err("Error: as_bot needs a bot token (SLACK_BOT_TOKEN)");
            return Ok(Next::Exit(1));
        };
        (b, None)
    } else {
        (look_tok.clone(), look_ck.clone())
    };
    let api = Api::new(cfg).map_err(|_| Fail::HandBack)?;
    let mut plan: Vec<Planned> = Vec::new();
    let mut refused: Vec<String> = Vec::new();
    for item in items {
        let dest = item.str("to").to_string();
        let r = match reply_target(&api, cfg, &look_tok, look_ck.as_deref(), &scope, &settings, &dest) {
            Err(Stop::HandBack) => return Err(Fail::HandBack),
            Err(Stop::Error(m)) => {
                refused.push(format!("{}: {}", item.file, gate::friendly_slack_error(&m)));
                continue;
            }
            Ok(Err(why)) => {
                refused.push(format!("{}: {why}", item.file));
                continue;
            }
            Ok(Ok(r)) => r,
        };
        let text = apply_prefix(item.str("text"), settings.prefix.as_deref());
        if js::trim(&text).is_empty() {
            refused.push(format!("{}: empty", item.file));
            continue;
        }
        // send/reply's URL-boundary refusal: a glued URL stays queued.
        if let Err(m) = urlguard::guard_url_boundaries(&text, false, &mut |w| out::err(w), &urlguard::ALL_SIDES, true) {
            refused.push(format!("{}: {}", item.file, gate::friendly_slack_error(&m)));
            continue;
        }
        // What sending it will need, settled now: recordSent redacts the
        // queued text, archives the inbox entry it answers (by a string ts or
        // name), and recordFailure counts `attempts` up.
        let redacted = redact::redact(item.str("text"), &[]).map_err(|_| Fail::HandBack)?;
        match item.entry.get("in_reply_to") {
            Some(Js::Str(r)) if !r.is_empty() => {
                inbox::list_inbox(&scope)?;
            }
            v if inbox::truthy(v) => return Err(Fail::HandBack),
            _ => {}
        }
        if !matches!(item.entry.get("attempts"), None | Some(Js::Null | Js::Num(_) | Js::Str(_) | Js::Bool(_))) {
            return Err(Fail::HandBack);
        }
        plan.push(Planned { item, channel: r.0, thread_ts: r.1, text, redacted });
    }
    for r in &refused {
        out::err(&format!("refused (stays queued): {r}"));
    }
    if plan.is_empty() {
        return Ok(Next::Exit(2));
    }
    let n = plan.len();
    let mut lines = vec![format!("OUTBOX — {n} repl{}{}:", if n == 1 { "y" } else { "ies" }, if as_bot { " as the bot" } else { "" })];
    for p in &plan {
        let shown = js::slice_utf16(&gate::strip_terminal_controls(&p.text).replace('\n', "⏎"), 120);
        let masked = if p.text.contains("[redacted:") { "  (secrets were masked when queued: this is what posts)" } else { "" };
        lines.push(format!("  → {} thread {}: {shown}{masked}", p.channel, p.thread_ts));
    }
    let parts: Vec<String> = plan.iter().map(|p| format!("{}:{}:{}", p.channel, p.thread_ts, p.text)).collect();
    let mut all: Vec<&str> = vec!["outbox", if as_bot { "bot" } else { "user" }];
    all.extend(parts.iter().map(String::as_str));
    let expected = gate::safety_code(&all);
    if code.as_deref() != Some(expected.as_str()) {
        let clock = gate::clock_line(cfg, scope::now_ms() as i64, None).map_err(|_| Fail::HandBack)?;
        return Ok(Next::Gate { provided: code, expected, lines, clock });
    }
    Ok(Next::Send(Box::new(Batch { scope, plan, token: send_tok, cookie: send_ck })))
}

/// Past the gate: each reply posted, then recorded (or its failure).
fn send_batch(ready: &Ready, batch: Batch) -> ! {
    let Ok(api) = Api::new(&ready.cfg) else { out::hand_back() };
    let Batch { scope, plan, token, cookie } = batch;
    let mut failed = 0;
    for p in plan {
        out::commit_write("chat.postMessage");
        let post = Post { channel: &p.channel, text: &p.text, thread_ts: Some(&p.thread_ts), broadcast: false, metadata: None };
        let sent = match send::post_message(&api, &token, post, cookie.as_deref()) {
            Ok(ts) => {
                // The ts is what matters: a permalink that cannot be had is "".
                let link = send::get_permalink(&api, &token, &p.channel, &js::to_string(Some(&ts)), cookie.as_deref()).unwrap_or_else(|_| Value::String(String::new()));
                record_sent(&scope, &p, &ts, &link).map(|to| (ts, link, to))
            }
            Err(api::Fail::HandBack) => out::hand_back(),
            Err(e) => Err(Fail::Error(e.message())),
        };
        match sent {
            Ok((ts, link, to)) => {
                let shown = if js::truthy(Some(&link)) { js::to_string(Some(&link)) } else { js::to_string(Some(&ts)) };
                out::out(&format!("✓ {shown}  ({to})"));
            }
            Err(Fail::HandBack) => out::hand_back(),
            Err(Fail::Error(m) | Fail::Restricted(m)) => {
                let why = gate::friendly_slack_error(&m);
                if let Err(Fail::Error(m) | Fail::Restricted(m)) = record_failure(&p.item, &why) {
                    // Thrown from the catch: the handler's error.
                    out::err(&m);
                    out::exit(1);
                }
                out::err(&format!("✗ {}: {why}", p.item.file));
                failed += 1;
            }
        }
    }
    out::exit(if failed > 0 { 1 } else { 0 })
}

/// ts/inbox.ts recordSent: the sent/ record (text redacted), the outbox
/// file gone, the answered inbox entry archived; the record's path.
fn record_sent(scope: &Scope, p: &Planned, ts: &Value, link: &Value) -> Result<String, Fail> {
    let item = &p.item;
    let name = base_name(&item.file);
    let mut o = item.entry.clone();
    o.remove("error");
    o.set("text".into(), Js::Str(p.redacted.text.clone()));
    if !p.redacted.kinds.is_empty() {
        o.set("redacted".into(), Js::Arr(p.redacted.kinds.iter().map(|k| Js::Str(k.clone())).collect()));
    }
    o.set("ts".into(), Js::from_json(ts));
    o.set("permalink".into(), Js::from_json(link));
    o.set("channel".into(), Js::Str(p.channel.clone()));
    o.set("thread_ts".into(), Js::Str(p.thread_ts.clone()));
    o.set("sent_at".into(), Js::Str(scope::now_iso()));
    let to = settings::join(&settings::join(&scope.dir, "sent"), name);
    scope::atomic_write(&to, &yaml_file(&o))?;
    std::fs::remove_file(&item.file).map_err(|e| scope::fs_error(&e, "unlink", &item.file))?;
    if let Some(Js::Str(r)) = item.entry.get("in_reply_to").filter(|v| inbox::truthy(Some(v))) {
        inbox::mark_done(scope, r)?;
    }
    Ok(to)
}

/// ts/inbox.ts recordFailure: the entry rewritten with `attempts` counted up
/// (`(attempts ?? 0) + 1`) and why.
fn record_failure(item: &Listed, error: &str) -> Result<(), Fail> {
    let mut o = item.entry.clone();
    let attempts = match item.entry.get("attempts") {
        None | Some(Js::Null) => Js::Num(1.0),
        Some(Js::Num(n)) => Js::Num(n + 1.0),
        Some(Js::Bool(b)) => Js::Num(if *b { 2.0 } else { 1.0 }),
        // A string is concatenated with the 1.
        Some(Js::Str(s)) => Js::Str(format!("{s}1")),
        Some(_) => return Err(Fail::HandBack),
    };
    o.set("attempts".into(), attempts);
    o.set("error".into(), Js::Str(error.to_string()));
    scope::atomic_write(&item.file, &yaml_file(&o))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What bun gives for ts/scope.ts applyPrefix.
    #[test]
    fn prefixes_as_apply_prefix() {
        for (text, prefix, want) in [
            ("hi", None, "hi"),
            ("hi", Some("  "), "hi"),
            ("hi", Some("[ops]"), "[ops] hi"),
            ("  [ops] hi", Some("[ops]"), "[ops] hi"),
            ("[ops@host-1]\thi", Some("[ops]"), "[ops] hi"),
            ("[ops@HOST] hi", Some("[ops]"), "[ops] [ops@HOST] hi"),
            ("[ops@abcdefghijklmnopq] hi", Some("[ops]"), "[ops] [ops@abcdefghijklmnopq] hi"),
            ("[ops]", Some("[ops]"), ""),
            ("[ops]   ", Some(" [ops] "), ""),
            ("bot: hi", Some("bot:"), "bot: hi"),
            ("  bot:hi", Some("bot:"), "bot: hi"),
            ("bot:", Some("bot:"), ""),
            ("x", Some("[a b]"), "[a b] x"),
            ("[a@b] x", Some("[a@b]"), "[a@b] x"),
        ] {
            assert_eq!(apply_prefix(text, prefix), want, "{text:?} {prefix:?}");
        }
    }
}
