//! `slack channel ls` and `slack channel get` (group aliases `channels`,
//! `ch`; `ls` also as `list`): ts/cli.ts cmdChannels and the inline `get`
//! handler. The group's writes (`invite`, `create`, `rename`) and every
//! shape not parsed here are handed back. tests/parity/channels-users.test.ts
//! holds the proof.

use crate::api::{Api, Fail};
use crate::cli::{self, Kind, Opt, GLOBAL};
use crate::resolve::{self, elements, next_cursor};
use crate::{identity, js, out};
use serde_json::{Map, Value};

const LIMIT: Opt = Opt { names: &["--limit", "-n"], kind: Kind::Number };
const FILTER: Opt = Opt { names: &["--filter", "-f"], kind: Kind::Name };
const ALL: Opt = Opt { names: &["--all"], kind: Kind::Flag };
const FORMAT: Opt = Opt { names: &["--format"], kind: Kind::Name };
const JSON: Opt = Opt { names: &["--json"], kind: Kind::Flag };

struct LsOpts {
    limit: usize,
    filter: Option<String>,
    all: bool,
    jsonl: bool,
    workspace: Option<String>,
}

/// `channel ls`'s argument shapes; `None` hands the invocation back.
fn parse_ls(args: &[String]) -> Option<LsOpts> {
    let p = cli::parse(args, &[&LIMIT, &FILTER, &ALL, &FORMAT, &JSON, &GLOBAL[0], &GLOBAL[1]], 0)?;
    let format = p.values[3].as_deref().unwrap_or("text");
    if !matches!(format, "text" | "jsonl") {
        return None;
    }
    Some(LsOpts {
        limit: p.values[0].as_deref().map_or(Some(200), |v| v.parse().ok())?,
        filter: p.values[1].clone(),
        all: p.values[2].is_some(),
        jsonl: p.values[4].is_some() || format == "jsonl",
        workspace: p.values[5].clone(),
    })
}

struct GetOpts {
    channel: String,
    workspace: Option<String>,
}

/// `channel get <channel>`'s argument shapes.
fn parse_get(args: &[String]) -> Option<GetOpts> {
    let p = cli::parse(args, &[&GLOBAL[0], &GLOBAL[1]], 1)?;
    Some(GetOpts { channel: p.positionals.into_iter().next()?, workspace: p.values[0].clone() })
}

/// `args`: the arguments, `@who` included.
pub fn run(args: &[String]) -> ! {
    let rest = identity::split_who(args).1;
    let (Some(group), Some(sub)) = (rest.first(), rest.get(1)) else { out::hand_back() };
    let path = [group.as_str(), sub.as_str()];
    match sub.as_str() {
        "ls" | "list" => {
            let Some(o) = parse_ls(&rest[2..]) else { out::hand_back() };
            cli::serve(args, &path, o.workspace.as_deref(), |api, token, cookie| ls(api, token, cookie, &o))
        }
        "get" => {
            let Some(o) = parse_get(&rest[2..]) else { out::hand_back() };
            cli::serve(args, &path, o.workspace.as_deref(), |api, token, cookie| get(api, token, cookie, &o))
        }
        _ => out::hand_back(),
    }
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
/// sort is stable, so any stable sort gives its order; a NaN or an infinity
/// would make the order JSC's own, which is handed back.
pub fn sort_desc_by_number(list: &mut [Value], key: impl Fn(&Value) -> f64) -> Result<(), Fail> {
    if list.len() < 2 {
        return Ok(());
    }
    let keyed: Vec<f64> = list.iter().map(&key).collect();
    if keyed.iter().any(|k| !k.is_finite()) {
        return Err(Fail::HandBack);
    }
    let mut order: Vec<usize> = (0..list.len()).collect();
    order.sort_by(|&a, &b| keyed[b].partial_cmp(&keyed[a]).unwrap_or(std::cmp::Ordering::Equal));
    let sorted: Vec<Value> = order.into_iter().map(|i| list[i].clone()).collect();
    list.clone_from_slice(&sorted);
    Ok(())
}

/// ts/cli.ts cmdChannels.
fn ls(api: &Api, token: &str, cookie: Option<&str>, o: &LsOpts) -> Result<Vec<String>, Fail> {
    let filter = o.filter.as_deref().map(resolve::lower).transpose()?;
    let mut channels = Vec::new();
    for c in list_conversations(api, token, cookie)?.iter().map(record) {
        if !o.all && js::get(Some(&c), "is_member") != Some(&Value::Bool(true)) {
            continue;
        }
        if let Some(f) = filter.as_deref().filter(|f| !f.is_empty()) {
            let name = match js::get(Some(&c), "name") {
                Some(Value::String(n)) => n.as_str(),
                _ => "",
            };
            if !resolve::lower_name(name)?.includes(f).ok_or(Fail::HandBack)? {
                continue;
            }
        }
        channels.push(c);
    }
    sort_desc_by_number(&mut channels, |c| js::to_number(js::coalesce(js::get(Some(c), "updated"), Some(&Value::from(0)))))?;
    channels.truncate(o.limit);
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
fn get(api: &Api, token: &str, cookie: Option<&str>, o: &GetOpts) -> Result<Vec<String>, Fail> {
    let r = &o.channel;
    let channel_ref = if r.starts_with(['#', '@', 'C', 'G', 'D']) { r.clone() } else { format!("#{r}") };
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

    fn args(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn shapes() {
        let o = parse_ls(&args(&["-n", "5", "-f", "gen", "--all", "--format", "jsonl", "-w", "acme"])).unwrap();
        assert_eq!((o.limit, o.filter.as_deref(), o.all, o.jsonl, o.workspace.as_deref()), (5, Some("gen"), true, true, Some("acme")));
        let o = parse_ls(&args(&["--json", "--format=text"])).unwrap();
        assert!(o.jsonl && o.limit == 200 && !o.all);
        for bad in [&["x"][..], &["--format", "xml"], &["-n5"], &["--filter"], &["-f", ""], &["--all", "false"], &["--bogus"]] {
            assert!(parse_ls(&args(bad)).is_none(), "{bad:?}");
        }
        assert_eq!(parse_get(&args(&["general", "--as-user"])).unwrap().channel, "general");
        for bad in [&[][..], &["a", "b"], &["a", "--json"]] {
            assert!(parse_get(&args(bad)).is_none(), "{bad:?}");
        }
    }

    #[test]
    fn newest_first_and_stable() {
        let mut v: Vec<Value> = serde_json::from_str(r#"[{"id":"a","updated":1},{"id":"b"},{"id":"c","updated":"3"},{"id":"d","updated":1}]"#).unwrap();
        sort_desc_by_number(&mut v, |c| js::to_number(js::coalesce(js::get(Some(c), "updated"), Some(&Value::from(0))))).ok().unwrap();
        let ids: Vec<&str> = v.iter().map(|c| c["id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["c", "a", "d", "b"]);
        let mut nan: Vec<Value> = serde_json::from_str(r#"[{"updated":"x"},{"updated":1}]"#).unwrap();
        assert!(sort_desc_by_number(&mut nan, |c| js::to_number(c.get("updated"))).is_err());
    }
}
