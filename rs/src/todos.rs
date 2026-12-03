//! `slack todos` (ls, add, done, edit, rm): Slack's To-dos tab through the
//! desktop session's `saved.*` API, as ts/cli.ts cmdTodos and cmdTodosWrite
//! and ts/slackTodos.ts read and write it, request by request.
//!
//! `ls` reads the whole view (up to 20 pages), sorts it by due date and
//! shows each item with where it lives and the message it points at. The
//! writes find the saved item first (saved.delete answers ok when there is
//! nothing to delete), preview it behind the confirm gate, then call
//! saved.add / saved.update / saved.delete.
//!
//! A `--due` time other than a Unix ts, and the gate's due line (fmtPostAt:
//! the local time as `Intl` sv-SE writes it), are the JavaScript's until
//! their port lands (rs/src/schedule.rs on build/rs-p7).

use crate::api::{Api, Fail};
use crate::config::{Config, HandBack};
use crate::middleware::Ready;
use crate::send::{Code, Stop};
use crate::session::{self, ChLabels};
use crate::yargs::Argv;
use crate::{cli, gate, js, newlines, out, resolve, target, tz, writers};
use serde_json::{Map, Value};
use std::cmp::Ordering;

/// ts/cli.ts TODOS_PAGE: items per saved.list page.
const PAGE: usize = 50;
/// ts/cli.ts TODOS_MAX_PAGES: the most saved.list pages one command reads.
const MAX_PAGES: usize = 20;

/// ts/slackTodos.ts TodoItem.
#[derive(Clone, Debug, PartialEq)]
struct TodoItem {
    channel: String,
    ts: String,
    /// Epoch seconds; 0 = no due date.
    due: f64,
    completed: f64,
    todo_state: String,
    state: String,
    archived: bool,
    item_type: String,
}

impl TodoItem {
    /// `{ ...t }` as JSON.stringify writes it.
    fn to_json(&self) -> Map<String, Value> {
        let mut m = Map::new();
        m.insert("channel".into(), Value::from(self.channel.clone()));
        m.insert("ts".into(), Value::from(self.ts.clone()));
        m.insert("due".into(), Value::from(self.due));
        m.insert("completed".into(), Value::from(self.completed));
        m.insert("todoState".into(), Value::from(self.todo_state.clone()));
        m.insert("state".into(), Value::from(self.state.clone()));
        m.insert("archived".into(), Value::Bool(self.archived));
        m.insert("itemType".into(), Value::from(self.item_type.clone()));
        m
    }

    /// ts/slackTodos.ts isDone.
    fn is_done(&self) -> bool {
        self.completed > 0.0 || self.state == "completed" || self.todo_state == "completed"
    }
}

/// ts/slackTodos.ts parseSavedItems: the items of one saved.list page.
fn parse_saved_items(resp: &Value) -> Vec<TodoItem> {
    let s = |x: &Value, k: &str| js::get(Some(x), k).and_then(Value::as_str).unwrap_or("").to_string();
    let n = |x: &Value, k: &str| {
        let v = match js::get(Some(x), k) {
            Some(v @ (Value::Number(_) | Value::String(_))) => js::to_number(Some(v)),
            _ => 0.0,
        };
        if v.is_finite() {
            v
        } else {
            0.0
        }
    };
    js::array(js::get(Some(resp), "saved_items"))
        .iter()
        .filter(|x| x.is_object())
        .map(|x| TodoItem {
            channel: s(x, "item_id"),
            ts: s(x, "ts"),
            due: n(x, "date_due"),
            completed: n(x, "date_completed"),
            todo_state: s(x, "todo_state"),
            state: s(x, "state"),
            archived: js::get(Some(x), "is_archived") == Some(&Value::Bool(true)),
            item_type: s(x, "item_type"),
        })
        .collect()
}

/// ts/slackTodos.ts sortTodos: soonest due first, then the items without
/// one, newest message first. `None` when two of those have a ts that is no
/// finite number: the comparator says NaN there, whose order is the
/// runtime's sort's own.
fn sort_todos(items: &[TodoItem]) -> Option<Vec<TodoItem>> {
    let undated: Vec<f64> = items.iter().filter(|t| t.due == 0.0).map(|t| js::string_to_number(&t.ts)).collect();
    if undated.len() > 1 && undated.iter().any(|x| !x.is_finite()) {
        return None;
    }
    let mut out = items.to_vec();
    out.sort_by(|a, b| {
        if a.due != 0.0 && b.due != 0.0 {
            return a.due.partial_cmp(&b.due).unwrap_or(Ordering::Equal);
        }
        if a.due != b.due {
            return if a.due != 0.0 { Ordering::Less } else { Ordering::Greater };
        }
        // Number(b.ts) - Number(a.ts)
        js::string_to_number(&b.ts).partial_cmp(&js::string_to_number(&a.ts)).unwrap_or(Ordering::Equal)
    });
    Some(out)
}

/// ts/slackTodos.ts todoStatus with formatYmdHm: the checkbox and the due
/// date (OVERDUE when past it).
fn todo_status(t: &TodoItem, now_sec: f64) -> Result<String, HandBack> {
    let done = t.is_done();
    let check = if done {
        "☑"
    } else if t.todo_state == "to_do" {
        "☐"
    } else {
        "·"
    };
    if t.due == 0.0 {
        return Ok(format!("{check} no due date"));
    }
    let overdue = if !done && t.due < now_sec { "  OVERDUE" } else { "" };
    Ok(format!("{check} due {}{overdue}", writers::format_ymd_hm(t.due)?))
}

/// ts/slackTodos.ts messagePermalink.
fn message_permalink(team_url: &str, channel: &str, ts: &str) -> String {
    format!("{}/archives/{channel}/p{}", team_url.trim_end_matches('/'), ts.replacen('.', "", 1))
}

/// authScopes' `url` and `userId` as cmdTodos and cmdTodosWrite read them (in
/// a try/catch: `""` when it fails); `Err` for a value that is not a string,
/// which the TypeScript would use as one.
fn team_url_and_me(api: &Api, token: &str, cookie: Option<&str>) -> Result<(String, String), HandBack> {
    match api.auth_scopes(token, cookie) {
        Ok(a) => match (&a.url, &a.user_id) {
            (Value::String(u), Value::String(me)) => Ok((u.clone(), me.clone())),
            _ => Err(HandBack),
        },
        Err(Fail::HandBack) => Err(HandBack),
        Err(_) => Ok((String::new(), String::new())),
    }
}

/// `replies(token, channel, ts, 1, cookie)` and the message whose ts is
/// `ts` in it; `None` when it cannot be read (the TypeScript's try/catch).
fn message_at(api: &Api, token: &str, channel: &str, ts: &str, cookie: Option<&str>) -> Result<Option<Value>, HandBack> {
    let mut resp = match api.get(token, "conversations.replies", &[("channel", channel), ("ts", ts), ("limit", "1")], cookie) {
        Ok(r) => r,
        Err(Fail::HandBack) => return Err(HandBack),
        Err(_) => return Ok(None),
    };
    newlines::repair_messages(&mut resp)?;
    Ok(js::array(js::get(Some(&resp), "messages")).iter().find(|m| js::get(Some(m), "ts").and_then(Value::as_str) == Some(ts)).cloned())
}

/// `@<userName>: ` for the message's author, `""` without one.
fn author_of(api: &Api, token: &str, msg: Option<&Value>, cookie: Option<&str>) -> Result<String, HandBack> {
    match js::get(msg, "user") {
        Some(Value::String(u)) => Ok(format!("@{}: ", session::user_name(api, token, u, cookie)?)),
        _ => Ok(String::new()),
    }
}

/// The message's first line, cut at 100 code units with `…`.
fn head_of(msg: Option<&Value>) -> String {
    let raw = match js::get(msg, "text") {
        Some(Value::String(t)) => t.split('\n').next().unwrap_or("").to_string(),
        _ => "(message not readable)".to_string(),
    };
    if js::utf16_len(&raw) > 100 {
        format!("{}…", js::slice_utf16(&raw, 100))
    } else {
        raw
    }
}

fn hand_back_on<T>(r: Result<T, HandBack>) -> T {
    r.unwrap_or_else(|HandBack| out::hand_back())
}

/// A failure of the TypeScript's: a thrown Error (its message, exit 1), or
/// the JavaScript's to answer.
fn fail(e: Stop) -> ! {
    match e {
        Stop::HandBack => out::hand_back(),
        Stop::Error(m) => cli::fail(&m),
    }
}

/// `slack todos [ls]`: the yargs handler (the --limit check), then cmdTodos.
pub fn ls(ready: &Ready, argv: &Argv) -> ! {
    let limit = match argv.get("limit") {
        Some(Value::Number(n)) if n.as_f64().is_some_and(|x| x.fract() == 0.0 && x >= 1.0) => n.as_f64().unwrap_or(1.0),
        v => {
            out::err(&format!("Error: --limit must be a whole number of at least 1 (got {}).", js::to_string(v)));
            out::exit(2)
        }
    };
    let (Some(filter), Some(json)) = (argv.str("filter"), cli::boolean(argv, "json")) else { out::hand_back() };
    let Some(token) = ready.token.as_deref() else { out::hand_back() };
    let Ok(api) = Api::new(&ready.cfg) else { out::hand_back() };
    match cmd_todos(&api, &ready.cfg, token, ready.cookie.as_deref(), filter, limit, json) {
        Ok(()) => out::exit(0),
        Err(e) => fail(e),
    }
}

fn cmd_todos(api: &Api, cfg: &Config, token: &str, cookie: Option<&str>, filter: &str, limit: f64, json: bool) -> Result<(), Stop> {
    let mut items: Vec<TodoItem> = Vec::new();
    let mut cursor: Option<String> = None;
    let mut pages = 0;
    loop {
        let resp = session::saved_list(api, token, filter, PAGE, cursor.as_deref(), cookie)?;
        items.extend(parse_saved_items(&resp));
        cursor = session::next_cursor(&resp);
        if cursor.is_none() {
            break;
        }
        pages += 1;
        if pages >= MAX_PAGES {
            break;
        }
    }
    if cursor.is_some() {
        out::err(&format!("Note: read the first {} items only ({MAX_PAGES} pages); the order covers those.", items.len()));
    }
    let mut shown = sort_todos(&items).ok_or(Stop::HandBack)?;
    shown.truncate(limit.min(shown.len() as f64) as usize);

    if shown.is_empty() {
        let line = if filter == "todo" { "No to-dos.".to_string() } else { format!("No {filter} items.") };
        if json {
            out::err(&line);
        } else {
            out::out_held(&line);
        }
        return Ok(());
    }
    if !json && shown.iter().any(|t| t.due != 0.0) {
        tz::check_local_clock(cfg)?;
    }

    let (team_url, me) = team_url_and_me(api, token, cookie)?;
    let mut labels = ChLabels::new(api, token, cookie, &me);
    let now = tz::now_ms() / 1000.0;
    for t in &shown {
        let msg = if !t.channel.is_empty() && !t.ts.is_empty() { message_at(api, token, &t.channel, &t.ts, cookie)? } else { None };
        let link = match (t.channel.is_empty() || t.ts.is_empty(), team_url.is_empty()) {
            (true, _) => String::new(),
            (false, false) => message_permalink(&team_url, &t.channel, &t.ts),
            (false, true) => format!("{}:{}", t.channel, t.ts),
        };
        if json {
            let mut o = t.to_json();
            o.insert("done".into(), Value::Bool(t.is_done()));
            o.insert("permalink".into(), Value::from(link));
            let field = |k: &str| js::coalesce(js::get(msg.as_ref(), k), None).cloned().unwrap_or(Value::Null);
            o.insert("user".into(), field("user"));
            o.insert("text".into(), field("text"));
            out::out_held(&js::stringify(&Value::Object(o)));
            continue;
        }
        let place = if t.channel.is_empty() {
            format!("({})", if t.item_type.is_empty() { "item" } else { &t.item_type })
        } else {
            labels.label(&t.channel)?
        };
        let author = author_of(api, token, msg.as_ref(), cookie)?;
        out::out_held(&format!("{}  {}", todo_status(t, now)?, gate::strip_terminal_controls(&place)));
        out::out_held(&format!("   {}", gate::strip_terminal_controls(&format!("{author}{}", head_of(msg.as_ref())))));
        if !link.is_empty() {
            out::out_held(&format!("   {link}"));
        }
    }
    Ok(())
}

/// ts/cli.ts TodoOp, as JSON.stringify writes it into the safety code.
#[derive(Clone, Debug, PartialEq)]
enum Op {
    Add { due: Option<f64>, saved: bool },
    Done { undo: bool },
    Edit { due: Option<f64>, todo: Option<bool> },
    Rm,
}

impl Op {
    fn json(&self) -> String {
        let mut m = Map::new();
        match self {
            Op::Add { due, saved } => {
                m.insert("kind".into(), Value::from("add"));
                if let Some(d) = due {
                    m.insert("due".into(), Value::from(*d));
                }
                m.insert("saved".into(), Value::Bool(*saved));
            }
            Op::Done { undo } => {
                m.insert("kind".into(), Value::from("done"));
                m.insert("undo".into(), Value::Bool(*undo));
            }
            Op::Edit { due, todo } => {
                m.insert("kind".into(), Value::from("edit"));
                if let Some(d) = due {
                    m.insert("due".into(), Value::from(*d));
                }
                if let Some(t) = todo {
                    m.insert("todo".into(), Value::Bool(*t));
                }
            }
            Op::Rm => {
                m.insert("kind".into(), Value::from("rm"));
            }
        }
        js::stringify(&Value::Object(m))
    }

    /// ts/cli.ts findOrder: the views to look in, most likely first.
    fn find_order(&self) -> [&'static str; 4] {
        match self {
            Op::Done { undo: true } => ["completed", "todo", "saved", "archived"],
            _ => ["todo", "saved", "completed", "archived"],
        }
    }

    /// ts/cli.ts todoOpLines with fmtPostAt.
    fn lines(&self, cfg: &Config) -> Result<Vec<String>, HandBack> {
        let due = |d: Option<f64>| -> Result<Vec<String>, HandBack> {
            Ok(match d {
                None => vec![],
                Some(d) if d != 0.0 => vec![format!("  Due:    {}", fmt_post_at(cfg, d)?)],
                Some(_) => vec!["  Due:    (clear the due date)".to_string()],
            })
        };
        Ok(match self {
            Op::Add { due: d, saved } => {
                let mut v = vec![format!("  Action: add as {}", if *saved { "a saved item (no checkbox)" } else { "a to-do" })];
                v.extend(due(*d)?);
                v
            }
            Op::Done { undo } => vec![format!("  Action: mark {}", if *undo { "NOT done (reopen)" } else { "done" })],
            Op::Edit { due: d, todo } => {
                let mut v = vec!["  Action: edit".to_string()];
                if let Some(t) = todo {
                    v.push(format!("  Kind:   {}", if *t { "to-do" } else { "saved item (no checkbox)" }));
                }
                v.extend(due(*d)?);
                v
            }
            Op::Rm => vec!["  Action: REMOVE from your To-dos (the message itself is untouched)".to_string()],
        })
    }
}

/// ts/cli.ts parsePostAt, as far as it is ported here: a Unix ts (10 or
/// more digits), or a text with no digit at all (never a date). `Ok(None)`:
/// `Cannot parse time`.
fn parse_post_at(at: &str) -> Result<Option<f64>, HandBack> {
    if at.len() >= 10 && at.bytes().all(|b| b.is_ascii_digit()) {
        return Ok(Some(js::parse_int(at)));
    }
    if !at.bytes().any(|b| b.is_ascii_digit()) {
        return Ok(None);
    }
    Err(HandBack)
}

/// ts/cli.ts fmtPostAt: not ported here yet.
fn fmt_post_at(_cfg: &Config, _post_at: f64) -> Result<String, HandBack> {
    Err(HandBack)
}

/// ts/cli.ts todoDue on `argv.due`: epoch seconds, or the error and exit 2.
fn todo_due(v: &Value) -> f64 {
    let parsed = match v {
        Value::String(s) => hand_back_on(parse_post_at(s)),
        // An array (the option given twice) has no `replace`: the
        // TypeError lands in the same catch.
        _ => None,
    };
    parsed.unwrap_or_else(|| {
        out::err(&format!("Error: cannot parse --due \"{}\" — use an ISO datetime (2026-11-01T18:00) or a Unix ts.", js::to_string(Some(v))));
        out::exit(2)
    })
}

/// `argv[key]` of a boolean option with a default; `None` (hand back) for
/// anything but a boolean.
fn bool_of(argv: &Argv, key: &str) -> Option<bool> {
    argv.get(key)?.as_bool()
}

/// `argv[key]` of a boolean option without a default: undefined, or a boolean.
fn opt_bool(argv: &Argv, key: &str) -> Option<Option<bool>> {
    match argv.get(key) {
        None => Some(None),
        Some(Value::Bool(b)) => Some(Some(*b)),
        Some(_) => None,
    }
}

/// `slack todos add <target>`.
pub fn add(ready: &Ready, argv: &Argv) -> ! {
    let Some(saved) = bool_of(argv, "saved") else { out::hand_back() };
    let due = argv.get("due").map(todo_due).filter(|d| *d != 0.0);
    write(ready, argv, Op::Add { due, saved })
}

/// `slack todos done <target>` (`complete`).
pub fn done(ready: &Ready, argv: &Argv) -> ! {
    let Some(undo) = bool_of(argv, "undo") else { out::hand_back() };
    write(ready, argv, Op::Done { undo })
}

/// `slack todos edit <target>`.
pub fn edit(ready: &Ready, argv: &Argv) -> ! {
    let (Some(todo), Some(saved)) = (opt_bool(argv, "todo"), opt_bool(argv, "saved")) else { out::hand_back() };
    let due = match argv.get("due") {
        None => None,
        Some(Value::String(s)) if s == "none" => Some(0.0),
        Some(v) => Some(todo_due(v)),
    };
    let todo = if todo == Some(true) {
        Some(true)
    } else if saved == Some(true) {
        Some(false)
    } else {
        None
    };
    write(ready, argv, Op::Edit { due, todo })
}

/// `slack todos rm <target>` (`remove`, `delete`).
pub fn rm(ready: &Ready, argv: &Argv) -> ! {
    write(ready, argv, Op::Rm)
}

fn write(ready: &Ready, argv: &Argv, op: Op) -> ! {
    let Some(target) = argv.str("target") else { out::hand_back() };
    let Some(code) = session::given_code(argv) else { out::hand_back() };
    let Some(token) = ready.token.as_deref() else { out::hand_back() };
    let Ok(api) = Api::new(&ready.cfg) else { out::hand_back() };
    match cmd_todos_write(&api, &ready.cfg, token, ready.cookie.as_deref(), target, &op, code.as_ref()) {
        Ok(()) => out::exit(0),
        Err(e) => fail(e),
    }
}

/// What ts/cli.ts findSavedItem found: the saved item, "unknown" (the page
/// cap was hit first) or nothing.
enum Found {
    Hit(TodoItem),
    Unknown,
    Absent,
}

/// ts/cli.ts findSavedItem: the views in `order`, page by page, at most
/// MAX_PAGES pages in all.
fn find_saved_item(api: &Api, token: &str, cookie: Option<&str>, channel: &str, ts: &str, order: &[&str]) -> Result<Found, Stop> {
    let mut pages = 0;
    for filter in order {
        let mut cursor: Option<String> = None;
        loop {
            if pages >= MAX_PAGES {
                return Ok(Found::Unknown);
            }
            pages += 1;
            let resp = session::saved_list(api, token, filter, PAGE, cursor.as_deref(), cookie)?;
            if let Some(hit) = parse_saved_items(&resp).into_iter().find(|t| t.channel == channel && t.ts == ts) {
                return Ok(Found::Hit(hit));
            }
            cursor = session::next_cursor(&resp);
            if cursor.is_none() {
                break;
            }
        }
    }
    Ok(Found::Absent)
}

/// ts/cli.ts cmdTodosWrite.
fn cmd_todos_write(api: &Api, cfg: &Config, token: &str, cookie: Option<&str>, target_s: &str, op: &Op, code: Option<&Code>) -> Result<(), Stop> {
    let r = target::split_ref_ts(target_s).map_err(Stop::Error)?;
    let Some(ts) = r.ts.filter(|t| !t.is_empty()) else {
        out::err("Error: a To-do points at a message — give its permalink or #chan:<ts> (see `slack todos ls`).");
        out::exit(2)
    };
    if matches!(op, Op::Edit { due: None, todo: None }) {
        out::err("Error: nothing to edit — pass --due <time|none>, --todo or --saved.");
        out::exit(2)
    }
    let channel = resolve::resolve_channel(api, token, &r.r#ref, cookie)?;
    let found = find_saved_item(api, token, cookie, &channel, &ts, &op.find_order())?;
    let is_add = matches!(op, Op::Add { .. });
    if matches!(found, Found::Unknown) && !is_add {
        out::err(&format!(
            "Error: not found in the first {} saved items — stopped there to stay under Slack's rate limits. Nothing was changed.",
            MAX_PAGES * PAGE
        ));
        out::exit(1)
    }
    let existing = match &found {
        Found::Hit(t) => Some(t.clone()),
        _ => None,
    };
    match (&existing, is_add) {
        (Some(e), true) => {
            let state = if e.is_done() {
                "done"
            } else if e.todo_state.is_empty() {
                "saved"
            } else {
                &e.todo_state
            };
            out::err(&format!("Error: that message is already in your To-dos ({state}) — use `slack todos edit` or `done`."));
            out::exit(1)
        }
        (None, false) => {
            out::err("Error: that message is not in your To-dos — nothing to change. `slack todos ls --filter saved` lists everything saved.");
            out::exit(1)
        }
        _ => {}
    }

    let (team_url, me) = team_url_and_me(api, token, cookie)?;
    let label = ChLabels::new(api, token, cookie, &me).label(&channel)?;
    let msg = message_at(api, token, &channel, &ts, cookie)?;
    let author = author_of(api, token, msg.as_ref(), cookie)?;
    let head = gate::mask_secrets(&head_of(msg.as_ref()));
    let now = tz::now_ms() / 1000.0;

    let expected = gate::safety_code(&["todos", &op.json(), &channel, &ts, &me]);
    if !session::code_matches(code, &expected) {
        let mut lines = vec!["--- To-do ------------------------------------".to_string()];
        lines.push(if me.is_empty() {
            "  For:    (your own To-dos)".to_string()
        } else {
            format!("  For:    @{} (your own To-dos)", session::user_name(api, token, &me, cookie)?)
        });
        lines.push(format!("  Where:  {}", gate::strip_terminal_controls(&label)));
        lines.push(format!("  Msg:    {}", gate::strip_terminal_controls(&format!("{author}{head}"))));
        if !team_url.is_empty() {
            lines.push(format!("  Link:   {}", message_permalink(&team_url, &channel, &ts)));
        }
        if let Some(e) = &existing {
            if e.due != 0.0 {
                tz::check_local_clock(cfg)?;
            }
            lines.push(format!("  Now:    {}", todo_status(e, now)?));
        }
        if matches!(found, Found::Unknown) {
            lines.push(format!("  Note:   not checked beyond the first {} saved items — it may already be saved", MAX_PAGES * PAGE));
        }
        lines.extend(op.lines(cfg)?);
        lines.push("----------------------------------------------".to_string());
        let clock = gate::clock_line(cfg, crate::quiet::now_ms(), None)?;
        gate::require_code(code.map(|c| c.text.as_str()), &expected, &lines, clock.as_deref());
    }

    let at = session::SavedRef { channel: &channel, ts: &ts };
    match op {
        Op::Add { due, saved } => {
            let due = due.filter(|d| *d != 0.0);
            let shown = match due {
                Some(d) => {
                    tz::check_local_clock(cfg)?;
                    format!(" (due {})", writers::format_ymd_hm(d)?)
                }
                None => String::new(),
            };
            out::commit_write("saved.add");
            session::saved_add(api, token, &at, !saved, due, cookie)?;
            out::out(&format!("✓ Added to your To-dos{shown}"));
        }
        Op::Done { undo } => {
            out::commit_write("saved.update");
            session::saved_update(api, token, &at, Some(if *undo { "uncompleted" } else { "completed" }), None, None, cookie)?;
            out::out(if *undo { "✓ Reopened" } else { "✓ Marked done" });
        }
        Op::Edit { due, todo } => {
            out::commit_write("saved.update");
            session::saved_update(api, token, &at, None, *todo, *due, cookie)?;
            out::out("✓ Updated");
        }
        Op::Rm => {
            out::commit_write("saved.delete");
            session::saved_delete(api, token, &at, cookie)?;
            out::out("✓ Removed from your To-dos");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn item(ts: &str, due: f64) -> TodoItem {
        TodoItem { channel: "C1".into(), ts: ts.into(), due, completed: 0.0, todo_state: "to_do".into(), state: String::new(), archived: false, item_type: "message".into() }
    }

    #[test]
    fn parse_and_sort() {
        let resp = json!({ "saved_items": [
            { "item_id": "C1", "ts": "1.1", "date_due": "1700000000", "date_completed": "x", "todo_state": "to_do", "is_archived": true, "item_type": "message" },
            [1], null, "x",
            { "item_id": 5, "date_due": "Infinity" },
        ] });
        let items = parse_saved_items(&resp);
        assert_eq!(items.len(), 2);
        assert_eq!((items[0].due, items[0].completed, items[0].archived), (1_700_000_000.0, 0.0, true));
        assert_eq!(items[1].channel, "");
        let sorted = sort_todos(&[item("3.0", 0.0), item("1.0", 20.0), item("5.0", 0.0), item("2.0", 10.0)]).unwrap();
        assert_eq!(sorted.iter().map(|t| t.ts.as_str()).collect::<Vec<_>>(), ["2.0", "1.0", "5.0", "3.0"]);
        assert!(sort_todos(&[item("x", 0.0), item("1.0", 0.0)]).is_none());
        assert!(sort_todos(&[item("x", 0.0), item("1.0", 5.0)]).is_some());
        assert_eq!(message_permalink("https://acme.slack.com//", "C1", "1700000000.000100"), "https://acme.slack.com/archives/C1/p1700000000000100");
    }

    #[test]
    fn ops() {
        assert_eq!(Op::Add { due: Some(1_800_000_000.0), saved: false }.json(), r#"{"kind":"add","due":1800000000,"saved":false}"#);
        assert_eq!(Op::Add { due: None, saved: true }.json(), r#"{"kind":"add","saved":true}"#);
        assert_eq!(Op::Edit { due: Some(0.0), todo: Some(false) }.json(), r#"{"kind":"edit","due":0,"todo":false}"#);
        assert_eq!(Op::Done { undo: true }.json(), r#"{"kind":"done","undo":true}"#);
        assert_eq!(Op::Rm.json(), r#"{"kind":"rm"}"#);
        assert_eq!(Op::Done { undo: true }.find_order()[0], "completed");
        assert_eq!(parse_post_at("1800000000").ok(), Some(Some(1_800_000_000.0)));
        assert_eq!(parse_post_at("tomorrow").ok(), Some(None));
        assert!(parse_post_at("2026-11-01T18:00").is_err());
    }
}
