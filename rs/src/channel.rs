//! `slack channel ls` and `slack channel get` (group aliases `channels`,
//! `ch`; `ls` also as `list`): ts/cli.ts cmdChannels and the inline `get`
//! handler, as main.rs' NATIVE table dispatches them (yargs.rs has parsed the
//! command line, the middleware has run). The group's writes (`invite`,
//! `create`, `rename`) are in rs/src/channel_write.rs.
//! tests/parity/channels-users.test.ts holds the proof.

use crate::api::{Api, Fail};
use crate::cli;
use crate::middleware::Ready;
use crate::resolve::{self, elements, next_cursor};
use crate::yargs::Argv;
use crate::{js, out};
use serde_json::{Map, Value};

struct LsOpts {
    /// `argv.limit` as it is (see `cli::num`).
    limit: Value,
    /// `argv.filter`: a string, or the array of one given twice.
    filter: Option<Value>,
    all: bool,
    jsonl: bool,
}

/// `channel ls`'s argv: `cmdChannels(tok, argv.limit, argv.filter, argv.all,
/// argv.json ? "jsonl" : argv.format, ck)`. `None` only for a workspace
/// `cli::workspace` does not answer.
fn ls_opts(argv: &Argv) -> Option<LsOpts> {
    cli::workspace(argv)?;
    Some(LsOpts {
        limit: cli::num(argv, "limit"),
        filter: argv.get("filter").filter(|v| !v.is_null()).cloned(),
        all: cli::flag(argv, "all"),
        jsonl: cli::flag(argv, "json") || argv.str("format") == Some("jsonl"),
    })
}

/// `channel get <channel>`'s argv.
fn get_opts(argv: &Argv) -> Option<String> {
    cli::workspace(argv)?;
    Some(argv.str("channel")?.to_string())
}

/// The `channel ls` handler.
pub fn ls(ready: &Ready, argv: &Argv) -> ! {
    let Some(o) = ls_opts(argv) else { out::hand_back() };
    cli::serve(ready, |api, token, cookie| answer_ls(api, token, cookie, &o))
}

/// The `channel get` handler.
pub fn get(ready: &Ready, argv: &Argv) -> ! {
    let Some(channel) = get_opts(argv) else { out::hand_back() };
    cli::serve(ready, |api, token, cookie| answer_get(api, token, cookie, &channel))
}

/// ts/slack.ts listConversations: every conversation type, every page.
pub fn list_conversations(api: &Api, token: &str, cookie: Option<&str>) -> Result<Vec<Value>, Fail> {
    let mut all = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        let mut params = vec![("limit", "200"), ("types", "public_channel,private_channel,im,mpim")];
        if let Some(c) = &cursor {
            params.push(("cursor", c));
        }
        let resp = api.get(token, "conversations.list", &params, cookie)?;
        all.extend(elements(js::get(Some(&resp), "channels"))?.iter().cloned());
        cursor = next_cursor(&resp);
        if cursor.is_none() {
            return Ok(all);
        }
    }
}

/// `asRecord(v)`.
pub fn record(v: &Value) -> Value {
    if v.is_object() { v.clone() } else { Value::Object(Map::new()) }
}

/// `list.sort((a, b) => Number(key(b)) - Number(key(a)))`: newest first.
/// With every key a finite number the comparator is consistent, and JSC's
/// sort is stable, so any stable sort gives its order. With a NaN or an
/// infinity among them (`updated: "soon"`) the comparator says NaN, which is
/// no order: the order is then the one JavaScriptCore's binary insertion
/// sort gives (`comparator(item, list[mid]) < 0` sends it left), which is
/// JSC's own up to seven items; past that JSC first looks for a run, which
/// this does not, so longer lists can come out otherwise there.
pub fn sort_desc_by_number(list: &mut [Value], key: impl Fn(&Value) -> f64) {
    if list.len() < 2 {
        return;
    }
    let keyed: Vec<f64> = list.iter().map(&key).collect();
    let mut order: Vec<usize> = (0..list.len()).collect();
    if keyed.iter().all(|k| k.is_finite()) {
        order.sort_by(|&a, &b| keyed[b].partial_cmp(&keyed[a]).unwrap_or(std::cmp::Ordering::Equal));
    } else {
        // comparator(a, b) = key(b) - key(a)
        let less = |a: usize, b: usize| keyed[b] - keyed[a] < 0.0;
        for i in 1..order.len() {
            let v = order[i];
            let (mut lo, mut hi) = (0, i);
            while lo < hi {
                let mid = (lo + hi) / 2;
                if less(v, order[mid]) {
                    hi = mid;
                } else {
                    lo = mid + 1;
                }
            }
            order[lo..=i].rotate_right(1);
        }
    }
    let sorted: Vec<Value> = order.into_iter().map(|i| list[i].clone()).collect();
    list.clone_from_slice(&sorted);
}

/// ts/cli.ts cmdChannels.
fn answer_ls(api: &Api, token: &str, cookie: Option<&str>, o: &LsOpts) -> Result<Vec<String>, Fail> {
    // `if (!filter)`, then `filter.toLowerCase()` for each channel kept so
    // far: the array of a --filter given twice has no such method.
    let filter: Option<Result<String, ()>> = match &o.filter {
        Some(Value::String(f)) if !f.is_empty() => Some(Ok(resolve::lower(f)?)),
        Some(v) if js::truthy(Some(v)) => Some(Err(())),
        _ => None,
    };
    let mut channels = Vec::new();
    for c in list_conversations(api, token, cookie)?.iter().map(record) {
        if !o.all && js::get(Some(&c), "is_member") != Some(&Value::Bool(true)) {
            continue;
        }
        if let Some(f) = &filter {
            let Ok(f) = f else { return Err(cli::not_a_function("filter.toLowerCase", "filter.toLowerCase()")) };
            let name = match js::get(Some(&c), "name") {
                Some(Value::String(n)) => n.as_str(),
                _ => "",
            };
            // `None` (passed on as it is) where rs/src/js.rs is not sure of the lower case.
            if !resolve::lower_name(name)?.includes(f).ok_or(Fail::HandBack)? {
                continue;
            }
        }
        channels.push(c);
    }
    sort_desc_by_number(&mut channels, |c| js::to_number(js::coalesce(js::get(Some(c), "updated"), Some(&Value::from(0)))));
    cli::slice_to(&mut channels, js::to_number(Some(&o.limit)));
    if o.jsonl {
        return Ok(channels.iter().map(js::stringify).collect());
    }
    Ok(channels
        .iter()
        .map(|c| {
            let c = Some(c);
            let id = js::to_string(js::coalesce(js::get(c, "id"), Some(&Value::String(String::new()))));
            let name = match (js::get(c, "name"), js::get(c, "user")) {
                (Some(Value::String(n)), _) => n.clone(),
                (_, Some(Value::String(u))) => u.clone(),
                _ => id.clone(),
            };
            let dm = js::get(c, "is_im") == Some(&Value::Bool(true)) || js::get(c, "is_mpim") == Some(&Value::Bool(true));
            let member_mark = if js::get(c, "is_member") == Some(&Value::Bool(true)) { "" } else { " (not joined)" };
            let meta = match js::get(js::get(c, "purpose"), "value") {
                Some(Value::String(p)) if !p.is_empty() => format!("  {}", js::slice_utf16(p.split('\n').next().unwrap_or(""), 60)),
                _ => String::new(),
            };
            format!("{}{name}  {id}{member_mark}{meta}", if dm { "@" } else { "#" })
        })
        .collect())
}

/// The inline `channel get` handler: no catch of its own, so every error
/// goes to yargs' `.fail` (its message, exit 1).
fn answer_get(api: &Api, token: &str, cookie: Option<&str>, r: &str) -> Result<Vec<String>, Fail> {
    let channel_ref = if r.starts_with(['#', '@', 'C', 'G', 'D']) { r.to_string() } else { format!("#{r}") };
    let channel_id = resolve::resolve_channel(api, token, &channel_ref, cookie)?;
    let resp = api.get(token, "conversations.info", &[("channel", channel_id.as_str())], cookie)?;
    let ch = record(js::get(Some(&resp), "channel").unwrap_or(&Value::Null));
    let ch = Some(&ch);
    let name = match js::get(ch, "name") {
        Some(Value::String(n)) => n.clone(),
        _ => channel_id.clone(),
    };
    let prefix = if js::get(ch, "is_im") == Some(&Value::Bool(true)) { "@" } else { "#" };
    let empty = Value::String(String::new());
    let text_of = |k: &str| js::to_string(js::coalesce(js::get(js::get(ch, k), "value"), Some(&empty)));
    let purpose = text_of("purpose");
    let topic = text_of("topic");
    let members = js::coalesce(js::coalesce(js::get(ch, "num_members"), js::get(ch, "member_count")), Some(&empty));
    let mut lines = vec![format!("{prefix}{name}  {channel_id}")];
    if !topic.is_empty() {
        lines.push(format!("topic:   {topic}"));
    }
    if !purpose.is_empty() {
        lines.push(format!("purpose: {purpose}"));
    }
    if js::truthy(members) {
        lines.push(format!("members: {}", js::to_string(members)));
    }
    lines.push(format!("private: {}", js::get(ch, "is_private") == Some(&Value::Bool(true))));
    Ok(lines)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::yargs::handler_argv;

    fn ls(a: &[&str]) -> Option<LsOpts> {
        handler_argv(&[&["channel", "ls"], a].concat()).and_then(|argv| ls_opts(&argv))
    }

    fn ids(v: &[Value]) -> Vec<&str> {
        v.iter().map(|c| c["id"].as_str().unwrap()).collect()
    }

    #[test]
    fn values() {
        let o = ls(&["-n", "5", "-f", "gen", "--all", "--format", "jsonl", "-w", "acme"]).unwrap();
        assert_eq!((js::to_string(Some(&o.limit)), o.filter, o.all, o.jsonl), ("5".into(), Some(Value::from("gen")), true, true));
        let o = ls(&["--json", "--format=text"]).unwrap();
        assert!(o.jsonl && js::to_string(Some(&o.limit)) == "200" && !o.all);
        let o = ls(&["-n5", "--all", "false", "-f"]).unwrap();
        assert_eq!((js::to_string(Some(&o.limit)), o.all, o.filter), ("5".into(), false, Some(Value::from(""))));
        assert_eq!(js::to_string(Some(&ls(&["-n", "1.5"]).unwrap().limit)), "1.5");
        assert_eq!(ls(&["-f", "a", "-f", "b"]).unwrap().filter, Some(serde_json::json!(["a", "b"])));
        assert!(ls(&["-w", ""]).is_none());
        let get = |a: &[&str]| handler_argv(&[&["channel", "get"], a].concat()).and_then(|argv| get_opts(&argv));
        assert_eq!(get(&["general", "--as-user"]).as_deref(), Some("general"));
    }

    #[test]
    fn newest_first_and_stable() {
        let key = |c: &Value| js::to_number(js::coalesce(js::get(Some(c), "updated"), Some(&Value::from(0))));
        let mut v: Vec<Value> = serde_json::from_str(r#"[{"id":"a","updated":1},{"id":"b"},{"id":"c","updated":"3"},{"id":"d","updated":1}]"#).unwrap();
        sort_desc_by_number(&mut v, key);
        assert_eq!(ids(&v), ["c", "a", "d", "b"]);
        // What bun gives (`[…].sort((a, b) => Number(b.updated ?? 0) - Number(a.updated ?? 0))`).
        let mut nan: Vec<Value> = serde_json::from_str(r#"[{"id":"a","updated":"x"},{"id":"b","updated":1}]"#).unwrap();
        sort_desc_by_number(&mut nan, key);
        assert_eq!(ids(&nan), ["a", "b"]);
        let mut nan: Vec<Value> = serde_json::from_str(r#"[{"id":"a","updated":1},{"id":"b","updated":"x"},{"id":"c","updated":3},{"id":"d","updated":2},{"id":"e","updated":"y"}]"#).unwrap();
        sort_desc_by_number(&mut nan, key);
        assert_eq!(ids(&nan), ["a", "b", "c", "d", "e"]);
        let mut nan: Vec<Value> = serde_json::from_str(r#"[{"id":"a","updated":1},{"id":"b","updated":3},{"id":"c","updated":"x"},{"id":"d","updated":2},{"id":"e","updated":5},{"id":"f"},{"id":"g","updated":4}]"#).unwrap();
        sort_desc_by_number(&mut nan, key);
        assert_eq!(ids(&nan), ["e", "g", "b", "d", "a", "c", "f"]);
    }
}
