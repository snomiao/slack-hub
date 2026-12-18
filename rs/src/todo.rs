//! `slack todo ls|set|flag|doctor` and `slack mytodo ls`: reaction-backed
//! task tracking (ts/todo.ts and the todo half of ts/cli.ts: runTodoLs,
//! cmdTodoLs, cmdTodoSet, cmdTodoFlag, cmdTodoDoctor).
//!
//! A task is a message carrying the marker reaction; its progress is a
//! second reaction (done > dropped > doing > pending, readers collapse by
//! that priority) and reason flags stack on top. The names come from
//! `~/.config/slack-cli/todo.json` over the defaults. `ls` is one search
//! (has:/hasmy: terms) printed by the native `search`; `set` adds the new
//! progress reaction before it removes the old ones; `doctor` finds messages
//! carrying two or more of your progress reactions and `--fix` repairs them.
//! `--no-cache` (on `todo` and `mytodo`) turns cache.json off.

use crate::api::{Api, Fail};
use crate::cache::{Cache, Lookups};
use crate::config::{Config, HandBack};
use crate::middleware::Ready;
use crate::send::{self, Stop};
use crate::yargs::Argv;
use crate::{cli, gate, js, newlines, out, resolve, search, target};
use serde_json::{json, Value};

/// Progress states, highest priority first (PROGRESS_ORDER).
pub const PROGRESS_ORDER: [&str; 4] = ["done", "dropped", "doing", "pending"];
/// FLAG_NAMES.
pub const FLAG_NAMES: [&str; 4] = ["alert", "needs-discussion", "waiting", "blocked"];

/// TodoConfig: the marker, the progress emoji (in PROGRESS_ORDER) and the
/// flag emoji (in FLAG_NAMES), without colons.
#[derive(Clone, Debug, PartialEq)]
pub struct TodoConfig {
    pub marker: String,
    pub progress: [String; 4],
    pub flags: [String; 4],
}

impl Default for TodoConfig {
    fn default() -> TodoConfig {
        let s = |a: [&str; 4]| a.map(str::to_string);
        TodoConfig {
            marker: "pushpin".into(),
            progress: s(["white_check_mark", "no_entry_sign", "eyes", "hourglass_flowing_sand"]),
            flags: s(["exclamation", "thinking_face", "speech_balloon", "lock"]),
        }
    }
}

impl TodoConfig {
    pub fn progress(&self, state: &str) -> &str {
        PROGRESS_ORDER.iter().position(|s| *s == state).map_or("", |i| &self.progress[i])
    }
    pub fn flag(&self, flag: &str) -> &str {
        FLAG_NAMES.iter().position(|s| *s == flag).map_or("", |i| &self.flags[i])
    }
}

/// stripColons: `s.replace(/^:+|:+$/g, "")`.
fn strip_colons(s: &str) -> &str {
    s.trim_start_matches(':').trim_end_matches(':')
}

/// A name from todo.json: a string that is not blank, trimmed, colons off.
fn name(v: Option<&Value>) -> Option<String> {
    match v {
        Some(Value::String(s)) if !js::trim(s).is_empty() => Some(strip_colons(js::trim(s)).to_string()),
        _ => None,
    }
}

/// loadTodoConfig: `~/.config/slack-cli/todo.json` over the defaults,
/// fail-soft; `Err` for JSON only the JavaScript reads.
pub fn load_todo_config(cfg: &Config) -> Result<TodoConfig, HandBack> {
    let mut c = TodoConfig::default();
    let path = cfg.home().join(".config").join("slack-cli").join("todo.json");
    let Ok(bytes) = std::fs::read(path) else { return Ok(c) };
    let raw = match js::json_parse(&String::from_utf8_lossy(&bytes)) {
        Ok(Some(v)) => v,
        Ok(None) => return Ok(c),
        Err(()) => return Err(HandBack),
    };
    if let Some(m) = name(js::get(Some(&raw), "marker")) {
        c.marker = m;
    }
    for (i, s) in PROGRESS_ORDER.iter().enumerate() {
        if let Some(v) = name(js::get(js::get(Some(&raw), "progress"), s)) {
            c.progress[i] = v;
        }
    }
    for (i, f) in FLAG_NAMES.iter().enumerate() {
        if let Some(v) = name(js::get(js::get(Some(&raw), "flags"), f)) {
            c.flags[i] = v;
        }
    }
    Ok(c)
}

/// hasTerm: `hasmy::eyes:` / `has::eyes:`, negated with `-`.
fn has_term(emoji: &str, shared: bool, negate: bool) -> String {
    format!("{}{}::{}:", if negate { "-" } else { "" }, if shared { "has" } else { "hasmy" }, strip_colons(emoji))
}

/// buildTodoQuery: the ONE search query that answers `todo ls --state`.
pub fn build_todo_query(state: &str, c: &TodoConfig, shared: bool, in_: Option<&str>, from: Option<&str>) -> String {
    let has = |e: &str| has_term(e, shared, false);
    let not = |e: &str| has_term(e, shared, true);
    let mut terms: Vec<String> = Vec::new();
    match state {
        "untriaged" => {
            terms.push(has(&c.marker));
            terms.extend(c.progress.iter().map(|e| not(e)));
        }
        "stuck" => {
            terms.push(has(&c.marker));
            terms.push(not(c.progress("done")));
            terms.push(not(c.progress("dropped")));
            terms.push(format!("({})", c.flags.iter().map(|f| has(f)).collect::<Vec<_>>().join(" OR ")));
        }
        "open" => {
            terms.push(has(&c.marker));
            terms.push(not(c.progress("done")));
            terms.push(not(c.progress("dropped")));
        }
        _ => {
            terms.push(has(c.progress(state)));
            let idx = PROGRESS_ORDER.iter().position(|s| *s == state).unwrap_or(0);
            terms.extend(c.progress[..idx].iter().map(|e| not(e)));
        }
    }
    if let Some(i) = in_.filter(|s| !s.is_empty()) {
        terms.push(if i.starts_with('#') || i.starts_with('@') { format!("in:{i}") } else { format!("in:#{i}") });
    }
    if let Some(f) = from.filter(|s| !s.is_empty()) {
        terms.push(if f == "me" || f.starts_with('@') { format!("from:{f}") } else { format!("from:@{f}") });
    }
    terms.join(" ")
}

/// cache.json as `--no-cache` leaves it (the `todo`/`mytodo` middleware).
fn cache(cfg: &Config, argv: &Argv) -> Cache {
    Cache::enabled(cfg.home().join(".config").join("slack-cli").join("cache.json"), argv.get("cache") != Some(&Value::Bool(false)))
}

/// A string option kept only when truthy (`if (argv.in) opts.in = argv.in`).
fn truthy_opt(argv: &Argv, key: &str) -> Option<String> {
    send::arg_truthy(argv, key)
}

// ─────────────────────────────── ls ───────────────────────────────

/// runTodoLs and cmdTodoLs: `mine` for `mytodo ls` (or `todo ls --mine`).
fn run_ls(ready: &Ready, argv: &Argv, mine: bool) -> ! {
    let cfg = &ready.cfg;
    let state = send::arg_str(argv, "state").unwrap_or_else(|| "open".to_string());
    let mine = mine || argv.get("mine") == Some(&Value::Bool(true));
    let count = match cli::count(argv, "n") {
        Some(n) => n,
        None => match argv.get("n") {
            Some(Value::Array(_)) => send::given_twice("n"),
            v => {
                // searchAll compares and slices with any number; a count
                // that is not a whole number is refused here instead.
                out::err(&format!("Error: -n {} is not a whole number of messages", js::to_string(v)));
                out::exit(1)
            }
        },
    };
    let json = argv.get("json") == Some(&Value::Bool(true));
    let in_ = truthy_opt(argv, "in");
    let from = truthy_opt(argv, "from");
    let cookie = ready.cookie.clone().filter(|c| !c.is_empty());
    let token = send::token_of(ready);
    ready.tok();
    let Ok(api) = Api::new(cfg) else { out::hand_back() };
    let Ok(c) = load_todo_config(cfg) else { out::hand_back() };
    let query = build_todo_query(&state, &c, !mine, in_.as_deref(), from.as_deref());
    if !json {
        let me = match api.auth_scopes(&token, cookie.as_deref()) {
            Ok(a) => gate::SelfId::from_values(&a.user_id, &a.user, &a.bot_id, &a.team),
            Err(Fail::HandBack) => out::hand_back(),
            Err(_) => None,
        };
        let scope = if mine { "your reactions only [hasmy:]" } else { "anyone's reactions [has:]" };
        out::err(&format!("(From: {} · matching {scope})", gate::sender_label(me.as_ref(), false)));
        out::err(&format!("(query: {query})"));
    }
    match api.retry("search.messages", || search::cmd_search(&api, &token, &query, count, json, cookie.as_deref(), cache(cfg, argv))) {
        Ok(()) => out::exit(0),
        Err(Fail::HandBack) => out::hand_back(),
        Err(e) => cli::fail(&e.message()),
    }
}

/// The `todo ls` (`list`) handler.
pub fn ls(ready: &Ready, argv: &Argv) -> ! {
    run_ls(ready, argv, false)
}

/// The `mytodo ls` (`list`) handler.
pub fn mytodo_ls(ready: &Ready, argv: &Argv) -> ! {
    run_ls(ready, argv, true)
}

// ─────────────────────────────── set / flag ───────────────────────────────

/// todoTarget: the channel and ts a `#chan:<ts>` / permalink target names;
/// one without a ts is the TypeScript's exit 2.
fn todo_target(api: &Api, lookups: &mut Lookups, token: &str, target_s: &str, channel_id: Option<&str>, cookie: Option<&str>) -> Result<(String, String), Stop> {
    let r = target::split_ref_ts(target_s).map_err(Stop::Error)?;
    let Some(ts) = r.ts.filter(|t| !t.is_empty()) else {
        out::err("Error: target must embed a message ts (e.g. #chan:1700000000.000100 or a Slack permalink URL)");
        out::exit(2)
    };
    let channel = match channel_id {
        Some(c) => c.to_string(),
        None => resolve::resolve_channel_cached(api, lookups, token, &r.r#ref, cookie)?,
    };
    Ok((channel, ts))
}

/// `r.users.includes(selfId)` for a user list of strings.
fn includes(users: &[String], self_id: &Value) -> bool {
    self_id.as_str().is_some_and(|me| users.iter().any(|u| u == me))
}

/// reactionsGet: `{name, users}` per reaction (`String(name ?? "")`, the
/// users as strings). A null reaction fails with bun's TypeError; reactions
/// that are not a list fail plainly (bun's TypeError there quotes its own
/// transpiled source).
fn reactions_get(api: &Api, token: &str, channel: &str, ts: &str, cookie: Option<&str>) -> Result<Vec<(String, Vec<String>)>, Stop> {
    let resp = api.retry("reactions.get", || api.get(token, "reactions.get", &[("channel", channel), ("timestamp", ts), ("full", "true")], cookie))?;
    let list = match js::coalesce(js::get(js::get(Some(&resp), "message"), "reactions"), None) {
        None => return Ok(Vec::new()),
        Some(Value::Array(a)) => a,
        Some(_) => return Err(Stop::Error("Error: reactions.get answered with reactions that are not a list".into())),
    };
    list.iter()
        .map(|r| match r {
            Value::Null => Err(Stop::Error("null is not an object (evaluating 'r.name')".into())),
            Value::Object(_) => {
                let name = js::to_string(Some(js::coalesce(js::get(Some(r), "name"), None).unwrap_or(&Value::String(String::new()))));
                let users = js::array(js::get(Some(r), "users")).iter().map(|u| js::to_string(Some(u))).collect();
                Ok((name, users))
            }
            _ => Ok((String::new(), Vec::new())),
        })
        .collect()
}

fn react(api: &Api, token: &str, method: &str, channel: &str, ts: &str, emoji: &str, cookie: Option<&str>) -> Result<Value, Fail> {
    out::commit_write(method);
    if method == "reactions.add" {
        return api.retry(method, || api.reaction_add(token, channel, &json!(ts), emoji, cookie));
    }
    api.retry(method, || api.post(token, method, &json!({ "channel": channel, "timestamp": ts, "name": emoji }), cookie))
}

/// todoSet's result.
struct SetResult {
    noop: bool,
    removed: Vec<String>,
    leftover: Vec<String>,
}

/// todoSet: add the new progress reaction FIRST, then remove the stale ones
/// one by one (a failed remove is left over, not an error).
#[allow(clippy::too_many_arguments)] // todoSet's own parameters, with the client and the lookups
fn todo_set(api: &Api, lookups: &mut Lookups, token: &str, channel: &str, ts: &str, target_emoji: &str, c: &TodoConfig, cookie: Option<&str>) -> Result<SetResult, Stop> {
    let self_id = lookups.identity(api, token, cookie)?.user_id;
    let reactions = reactions_get(api, token, channel, ts, cookie)?;
    let mine: Vec<&str> = reactions.iter().filter(|(_, users)| includes(users, &self_id)).map(|(n, _)| n.as_str()).collect();
    let my_progress: Vec<&str> = c.progress.iter().map(String::as_str).filter(|e| mine.contains(e)).collect();
    if my_progress.len() == 1 && my_progress[0] == target_emoji {
        return Ok(SetResult { noop: true, removed: Vec::new(), leftover: Vec::new() });
    }
    if !mine.contains(&target_emoji) {
        match react(api, token, "reactions.add", channel, ts, target_emoji, cookie) {
            Ok(_) => {}
            Err(e) => return Err(Stop::Error(e.message())),
        }
    }
    let mut removed = Vec::new();
    let mut leftover = Vec::new();
    for emoji in my_progress {
        if emoji == target_emoji {
            continue;
        }
        match react(api, token, "reactions.remove", channel, ts, emoji, cookie) {
            Ok(_) => removed.push(emoji.to_string()),
            Err(_) => leftover.push(emoji.to_string()),
        }
    }
    Ok(SetResult { noop: false, removed, leftover })
}

fn colons(list: &[String]) -> String {
    list.iter().map(|e| format!(":{e}:")).collect::<Vec<_>>().join(" ")
}

/// What `todo set` and `todo flag` are given, and how they end: a thrown
/// error through friendlySlackError, exit 1.
fn write_cmd(ready: &Ready, argv: &Argv, run: impl FnOnce(&Api, &mut Lookups, &str, Option<&str>, Option<&str>) -> Result<(), Stop>) -> ! {
    let channel_id = truthy_opt(argv, "channel-id");
    let cookie = ready.cookie.clone().filter(|c| !c.is_empty());
    let token = send::token_of(ready);
    ready.tok();
    let Ok(api) = Api::new(&ready.cfg) else { out::hand_back() };
    let mut lookups = Lookups::new(cache(&ready.cfg, argv));
    match run(&api, &mut lookups, &token, channel_id.as_deref(), cookie.as_deref()) {
        Ok(()) => out::exit(0),
        Err(Stop::HandBack) => out::hand_back(),
        Err(Stop::Error(m)) => {
            out::err(&gate::friendly_slack_error(&m));
            out::exit(1)
        }
    }
}

/// The `todo set` handler (cmdTodoSet).
pub fn set(ready: &Ready, argv: &Argv) -> ! {
    let (target_s, state) = (send::arg_str(argv, "target").unwrap_or_default(), send::arg_str(argv, "state").unwrap_or_default());
    let Ok(c) = load_todo_config(&ready.cfg) else { out::hand_back() };
    write_cmd(ready, argv, |api, lookups, token, channel_id, cookie| {
        let (channel, ts) = todo_target(api, lookups, token, &target_s, channel_id, cookie)?;
        let target_emoji = c.progress(&state);
        let res = todo_set(api, lookups, token, &channel, &ts, target_emoji, &c, cookie)?;
        if res.noop {
            out::out(&format!("= Already {state} (ts: {ts})"));
            return Ok(());
        }
        let removed = if res.removed.is_empty() { String::new() } else { format!(", removed {}", colons(&res.removed)) };
        out::out(&format!("✓ {state} :{target_emoji}: (ts: {ts}){removed}"));
        if !res.leftover.is_empty() {
            out::err(&format!(
                "⚠ {} could not be removed — this message now carries more than one progress reaction. Readers collapse by priority so nothing is lost; repair with:  slack todo doctor --in <#chan> --fix",
                colons(&res.leftover)
            ));
        }
        Ok(())
    })
}

/// The `todo flag` handler (cmdTodoFlag).
pub fn flag(ready: &Ready, argv: &Argv) -> ! {
    let (target_s, flag) = (send::arg_str(argv, "target").unwrap_or_default(), send::arg_str(argv, "flag").unwrap_or_default());
    let remove = js::truthy(argv.get("remove"));
    let Ok(c) = load_todo_config(&ready.cfg) else { out::hand_back() };
    write_cmd(ready, argv, |api, lookups, token, channel_id, cookie| {
        let (channel, ts) = todo_target(api, lookups, token, &target_s, channel_id, cookie)?;
        let emoji = c.flag(&flag);
        let method = if remove { "reactions.remove" } else { "reactions.add" };
        match react(api, token, method, &channel, &ts, emoji, cookie) {
            Ok(_) => {}
            Err(e) => return Err(Stop::Error(e.message())),
        }
        out::out(&format!("✓ {} {flag} :{emoji}: (ts: {ts})", if remove { "Cleared" } else { "Flagged" }));
        Ok(())
    })
}

// ─────────────────────────────── doctor ───────────────────────────────

/// DoctorFinding.
struct Finding {
    ts: String,
    text: String,
    emoji: Vec<String>,
    /// `None`: not fixed yet; `Some(Ok)`: fixed; `Some(Err(e))`: failed.
    fixed: Option<Result<(), String>>,
}

/// `(x ?? [])` for a list the TypeScript calls `what` on: anything else
/// fails with bun's TypeError, `expr` being the expression it quotes.
fn list_or_empty<'a>(v: Option<&'a Value>, expr: &str, call: &str) -> Result<&'a [Value], Stop> {
    match js::coalesce(v, None) {
        None => Ok(&[]),
        Some(Value::Array(a)) => Ok(a),
        Some(_) => Err(Stop::Error(format!("{expr} is not a function. (In '{call}', '{expr}' is undefined)"))),
    }
}

/// The names of the reactions `self_id` made on a history message.
fn my_reactions(m: &Value, self_id: &Value) -> Result<Vec<String>, Stop> {
    let mut mine = Vec::new();
    let reactions = list_or_empty(js::get(Some(m), "reactions"), "(m.reactions ?? []).filter", "(m.reactions ?? []).filter((r) => (r.users ?? []).map(String).includes(selfId))")?;
    for r in reactions {
        if r.is_null() {
            return Err(Stop::Error("null is not an object (evaluating 'r.users')".into()));
        }
        let users: Vec<String> = list_or_empty(js::get(Some(r), "users"), "(r.users ?? []).map", "(r.users ?? []).map(String)")?.iter().map(|u| js::to_string(Some(u))).collect();
        if includes(&users, self_id) {
            mine.push(js::to_string(Some(js::coalesce(js::get(Some(r), "name"), None).unwrap_or(&Value::String(String::new())))));
        }
    }
    Ok(mine)
}

/// `resp.response_metadata?.next_cursor || undefined`.
fn cursor_of(resp: &Value) -> Option<String> {
    js::get(js::get(Some(resp), "response_metadata"), "next_cursor").filter(|v| js::truthy(Some(v))).map(|v| js::to_string(Some(v)))
}

/// What `todo doctor` is given (cmdTodoDoctor's args).
struct DoctorArgs {
    /// `--in`.
    channel: String,
    channel_id: Option<String>,
    limit: f64,
    fix: bool,
}

/// todoDoctor and cmdTodoDoctor's report. Errors reach yargs' `.fail`: their
/// message, exit 1.
fn cmd_doctor(api: &Api, lookups: &mut Lookups, token: &str, a: &DoctorArgs, c: &TodoConfig, cookie: Option<&str>) -> Result<(), Stop> {
    let (limit, fix) = (a.limit, a.fix);
    let channel = match &a.channel_id {
        Some(id) => id.clone(),
        None => resolve::resolve_channel_cached(api, lookups, token, &a.channel, cookie)?,
    };
    let self_id = lookups.identity(api, token, cookie)?.user_id;
    let mut findings: Vec<Finding> = Vec::new();
    let mut scanned = 0usize;
    let mut cursor: Option<String> = None;
    let mut truncated = false;
    while (scanned as f64) < limit {
        let n = js::num_to_string(200f64.min(limit - scanned as f64));
        let mut params = vec![("channel", channel.as_str()), ("limit", n.as_str())];
        if let Some(cur) = &cursor {
            params.push(("cursor", cur));
        }
        let mut resp = api.retry("conversations.history", || api.get(token, "conversations.history", &params, cookie))?;
        newlines::repair_messages(&mut resp)?;
        // `resp.messages ?? []`, counted, then iterated: a text is its
        // characters (none of them a message with a ts).
        let messages: &[Value] = match js::coalesce(js::get(Some(&resp), "messages"), None) {
            None => &[],
            Some(Value::Array(a)) => a,
            Some(Value::String(t)) => {
                scanned += js::utf16_len(t);
                if t.is_empty() || cursor_of(&resp).is_none() {
                    break;
                }
                cursor = cursor_of(&resp);
                if scanned as f64 >= limit {
                    truncated = true;
                    break;
                }
                continue;
            }
            Some(Value::Number(_)) => return Err(Stop::Error("number is not iterable".into())),
            Some(Value::Object(_)) => return Err(Stop::Error("{} is not iterable".into())),
            Some(v) => return Err(Stop::Error(format!("{} is not iterable", js::to_string(Some(v))))),
        };
        scanned += messages.len();
        for m in messages {
            if m.is_null() {
                return Err(Stop::Error("null is not an object (evaluating 'm.ts')".into()));
            }
            let ts = js::to_string(Some(js::coalesce(js::get(Some(m), "ts"), None).unwrap_or(&Value::String(String::new()))));
            if ts.is_empty() {
                continue;
            }
            let mine = my_reactions(m, &self_id)?;
            let found: Vec<String> = c.progress.iter().filter(|e| mine.contains(e)).cloned().collect();
            if found.len() < 2 {
                continue;
            }
            let text = js::to_string(Some(js::coalesce(js::get(Some(m), "text"), None).unwrap_or(&Value::String(String::new()))));
            findings.push(Finding { ts, text: text.split('\n').next().unwrap_or("").to_string(), emoji: found, fixed: None });
        }
        cursor = cursor_of(&resp);
        if cursor.is_none() || messages.is_empty() {
            break;
        }
        if scanned as f64 >= limit {
            truncated = true;
            break;
        }
    }

    if fix {
        for f in &mut findings {
            let keep = f.emoji[0].clone();
            let attempt = || -> Result<(), Fail> {
                match react(api, token, "reactions.add", &channel, &f.ts, &keep, cookie) {
                    Ok(_) => {}
                    Err(e) if e.message().contains("already_reacted") => {}
                    Err(e) => return Err(e),
                }
                for emoji in f.emoji.iter().filter(|e| **e != keep) {
                    react(api, token, "reactions.remove", &channel, &f.ts, emoji, cookie)?;
                }
                Ok(())
            };
            f.fixed = Some(attempt().map_err(|e| e.message()));
        }
    }

    if findings.is_empty() {
        out::out(&format!("✓ No multi-state tasks in {scanned} message(s)."));
    } else {
        for f in &findings {
            let status = match &f.fixed {
                Some(Ok(())) => "fixed".to_string(),
                Some(Err(e)) => format!("FAILED: {e}"),
                None => "needs --fix".to_string(),
            };
            out::out(&format!(
                "{}  {} → keep :{}:  [{status}]  {}",
                f.ts,
                colons(&f.emoji),
                f.emoji[0],
                js::slice_utf16(&gate::strip_terminal_controls(&f.text), 60)
            ));
        }
        out::out(&format!("{} multi-state task(s) in {scanned} message(s).", findings.len()));
    }
    if truncated {
        out::err(&format!("⚠ Scan limit reached ({} messages) — older history was NOT checked. Raise it with --limit N.", js::num_to_string(limit)));
    }
    Ok(())
}

/// The `todo doctor` handler.
pub fn doctor(ready: &Ready, argv: &Argv) -> ! {
    let (channel, limit) = (send::arg_str(argv, "in").unwrap_or_default(), send::arg_number(argv, "limit").unwrap_or(f64::NAN));
    let fix = js::truthy(argv.get("fix"));
    let channel_id = truthy_opt(argv, "channel-id");
    let cookie = ready.cookie.clone().filter(|c| !c.is_empty());
    let token = send::token_of(ready);
    ready.tok();
    let Ok(api) = Api::new(&ready.cfg) else { out::hand_back() };
    let Ok(c) = load_todo_config(&ready.cfg) else { out::hand_back() };
    let mut lookups = Lookups::new(cache(&ready.cfg, argv));
    let a = DoctorArgs { channel, channel_id, limit, fix };
    match cmd_doctor(&api, &mut lookups, &token, &a, &c, cookie.as_deref()) {
        Ok(()) => out::exit(0),
        Err(Stop::HandBack) => out::hand_back(),
        Err(Stop::Error(m)) => cli::fail(&m),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // tests/todo.test.ts's query cases.
    #[test]
    fn queries() {
        let c = TodoConfig::default();
        assert_eq!(build_todo_query("open", &c, true, None, None), "has::pushpin: -has::white_check_mark: -has::no_entry_sign:");
        assert_eq!(build_todo_query("open", &c, false, Some("gtm"), Some("me")), "hasmy::pushpin: -hasmy::white_check_mark: -hasmy::no_entry_sign: in:#gtm from:me");
        assert_eq!(
            build_todo_query("untriaged", &c, true, Some("@bob"), Some("alice")),
            "has::pushpin: -has::white_check_mark: -has::no_entry_sign: -has::eyes: -has::hourglass_flowing_sand: in:@bob from:@alice"
        );
        assert_eq!(
            build_todo_query("stuck", &c, true, None, None),
            "has::pushpin: -has::white_check_mark: -has::no_entry_sign: (has::exclamation: OR has::thinking_face: OR has::speech_balloon: OR has::lock:)"
        );
        assert_eq!(build_todo_query("doing", &c, true, None, None), "has::eyes: -has::white_check_mark: -has::no_entry_sign:");
        assert_eq!(build_todo_query("done", &c, false, None, Some("@x")), "hasmy::white_check_mark: from:@x");
        assert_eq!(strip_colons("::a:b::"), "a:b");
        assert_eq!(strip_colons(":::"), "");
    }
}
