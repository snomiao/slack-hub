//! `slack user ls` and `slack user get` (group alias `usr`; `ls` also as
//! `list`): the inline handlers of ts/cli.ts, as main.rs' NATIVE table
//! dispatches them. tests/parity/channels-users.test.ts holds the proof.

use crate::api::{Api, Fail};
use crate::channel::{list_conversations, record};
use crate::cli;
use crate::middleware::Ready;
use crate::resolve::{self, elements, next_cursor};
use crate::yargs::Argv;
use crate::{js, out, tz};
use serde_json::Value;

#[derive(Debug, PartialEq)]
enum Format {
    Text,
    Jsonl,
    Yaml,
}

struct LsOpts {
    /// `argv.limit` as it is (see `cli::num`).
    limit: Value,
    /// `argv.filter`: a string, or the array of one given twice.
    filter: Option<Value>,
    format: Format,
    external: bool,
}

/// `user ls`'s argv (`argv.limit`, `argv.filter`, `argv.json ? "jsonl" :
/// argv.format`, `argv.external`): the array of a --format given twice is
/// neither "jsonl" nor "yaml", so text. `None` only for a workspace
/// `cli::workspace` does not answer.
fn ls_opts(argv: &Argv) -> Option<LsOpts> {
    cli::workspace(argv)?;
    let format = if cli::flag(argv, "json") {
        Format::Jsonl
    } else {
        match argv.str("format") {
            Some("jsonl") => Format::Jsonl,
            Some("yaml") => Format::Yaml,
            _ => Format::Text,
        }
    };
    Some(LsOpts { limit: cli::num(argv, "limit"), filter: argv.get("filter").filter(|v| !v.is_null()).cloned(), format, external: cli::flag(argv, "external") })
}

/// `user get <user>`'s argv.
fn get_opts(argv: &Argv) -> Option<String> {
    cli::workspace(argv)?;
    Some(argv.str("user")?.to_string())
}

/// The `user ls` handler.
pub fn ls(ready: &Ready, argv: &Argv) -> ! {
    let Some(o) = ls_opts(argv) else { out::hand_back() };
    cli::serve(ready, |api, token, cookie| answer_ls(api, token, cookie, &o))
}

/// The `user get` handler.
pub fn get(ready: &Ready, argv: &Argv) -> ! {
    let Some(user) = get_opts(argv) else { out::hand_back() };
    cli::serve(ready, |api, token, cookie| answer_get(api, token, cookie, &user))
}

/// ts/slack.ts listUsers: users.list, every page.
pub fn list_users(api: &Api, token: &str, cookie: Option<&str>) -> Result<Vec<Value>, Fail> {
    let mut all = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        let mut params = vec![("limit", "200")];
        if let Some(c) = &cursor {
            params.push(("cursor", c));
        }
        let resp = api.get(token, "users.list", &params, cookie)?;
        all.extend(elements(js::get(Some(&resp), "members"))?.iter().cloned());
        cursor = next_cursor(&resp);
        if cursor.is_none() {
            return Ok(all);
        }
    }
}

/// ts/slack.ts listConversationMembers: conversations.members, every page.
pub fn list_conversation_members(api: &Api, token: &str, channel: &str, cookie: Option<&str>) -> Result<Vec<Value>, Fail> {
    let mut all = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        let mut params = vec![("channel", channel), ("limit", "200")];
        if let Some(c) = &cursor {
            params.push(("cursor", c));
        }
        let resp = api.get(token, "conversations.members", &params, cookie)?;
        all.extend(elements(js::get(Some(&resp), "members"))?.iter().cloned());
        cursor = next_cursor(&resp);
        if cursor.is_none() {
            return Ok(all);
        }
    }
}

/// A failure inside one of `--external`'s `try { … } catch {}`: skipped, as
/// there. A `Fail::HandBack` from rs/src/api.rs (a body it could not read)
/// is passed on as it is.
fn skip_or_hand_back(e: Fail) -> Result<(), Fail> {
    match e {
        Fail::HandBack => Err(Fail::HandBack),
        _ => Ok(()),
    }
}

/// `--external`: the members of the externally shared channels that
/// users.list does not have, looked up one by one.
fn external(api: &Api, token: &str, cookie: Option<&str>, all: &mut Vec<Value>) -> Result<(), Fail> {
    let known: Vec<String> = all.iter().map(|u| js::to_string(js::get(Some(u), "id"))).collect();
    let shared: Vec<Value> = list_conversations(api, token, cookie)?
        .iter()
        .map(record)
        .filter(|c| js::get(Some(c), "is_ext_shared") == Some(&Value::Bool(true)) && js::truthy(js::get(Some(c), "name")))
        .collect();
    // `new Set<string>()` of what conversations.members gives: a member id
    // of another type (a number) is never among `known`'s strings, and is
    // a member of its own (5 and "5" are two); users.info gets `String(id)`.
    let mut extra: Vec<Value> = Vec::new();
    for c in &shared {
        let id = js::to_string(js::get(Some(c), "id"));
        match list_conversation_members(api, token, &id, cookie) {
            Ok(ids) => {
                for id in ids {
                    let is_known = matches!(&id, Value::String(s) if known.contains(s));
                    if !is_known && !extra.iter().any(|e| same_value_zero(e, &id)) {
                        extra.push(id);
                    }
                }
            }
            Err(e) => skip_or_hand_back(e)?,
        }
    }
    for id in &extra {
        let id = js::to_string(Some(id));
        match api.get(token, "users.info", &[("user", id.as_str())], cookie) {
            Ok(info) => {
                let u = record(js::get(Some(&info), "user").unwrap_or(&Value::Null));
                if js::truthy(js::get(Some(&u), "id")) {
                    all.push(u);
                }
            }
            Err(e) => skip_or_hand_back(e)?,
        }
    }
    Ok(())
}

/// SameValueZero, as a Set compares its members: objects and arrays by
/// identity (each one from JSON is its own), the rest by value.
fn same_value_zero(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Object(_) | Value::Array(_), _) | (_, Value::Object(_) | Value::Array(_)) => false,
        (Value::Number(x), Value::Number(y)) => x.as_f64() == y.as_f64(),
        _ => a == b,
    }
}

/// `String(v)` of a field, `fallback` for null and undefined (`v ?? x`).
fn text(v: Option<&Value>, fallback: &str) -> String {
    match js::coalesce(v, None) {
        None => fallback.to_string(),
        v => js::to_string(v),
    }
}

/// `String(v || "")`.
fn text_or_empty(v: Option<&Value>) -> String {
    if js::truthy(v) { js::to_string(v) } else { String::new() }
}

/// `[...new Set([display, real].filter((s) => s && s !== handle))]`.
fn other_names(display: String, real: String, handle: &str) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for n in [display, real] {
        if !n.is_empty() && n != handle && !names.contains(&n) {
            names.push(n);
        }
    }
    names
}

/// The local zone, looked up once and only when a person has a `tz`
/// (`Intl.DateTimeFormat().resolvedOptions().timeZone`). Where rs/src/tz.rs
/// cannot name it, UTC.
struct LocalZone<'c> {
    cfg: &'c crate::config::Config,
    zone: Option<&'static str>,
}

impl LocalZone<'_> {
    fn get(&mut self) -> &'static str {
        *self.zone.get_or_insert_with(|| local_zone(self.cfg))
    }
}

/// The local zone's name as bun gives it, or UTC where rs/src/tz.rs cannot
/// name it.
fn local_zone(cfg: &crate::config::Config) -> &'static str {
    tz::local_zone(cfg).unwrap_or("UTC")
}

/// ts/cli.ts's inline `yamlVal`, for `user ls --format yaml`.
fn yaml_val(v: &Value, indent: &str) -> String {
    match v {
        Value::Null => "null".into(),
        Value::String(s) if s.contains('\n') => format!("|\n  {}", s.split('\n').collect::<Vec<_>>().join("\n  ")),
        Value::String(s) => s.clone(),
        Value::Array(a) => a.iter().map(|i| format!("\n{indent}  - {}", yaml_val(i, &format!("{indent}  ")))).collect(),
        Value::Object(m) => js::key_order(m).into_iter().map(|k| format!("\n{indent}  {k}: {}", yaml_val(&m[k.as_str()], &format!("{indent}  ")))).collect(),
        other => js::to_string(Some(other)),
    }
}

/// The inline `user ls` handler.
fn answer_ls(api: &Api, token: &str, cookie: Option<&str>, o: &LsOpts) -> Result<Vec<String>, Fail> {
    // `argv.filter?.toLowerCase()` comes after users.list there; it has no
    // effect of its own, so an uncertain one declines before any request.
    // The array of a --filter given twice has no such method.
    let filter = match &o.filter {
        Some(Value::String(f)) => Some(resolve::lower(f)?),
        _ => None,
    };
    let raw = list_users(api, token, cookie)?;
    if o.filter.as_ref().is_some_and(|f| !f.is_string()) {
        return Err(cli::not_a_function("argv.filter?.toLowerCase", "argv.filter?.toLowerCase()"));
    }
    let mut all: Vec<Value> = raw.iter().map(record).collect();
    if o.external {
        external(api, token, cookie, &mut all)?;
    }
    let mut members = Vec::new();
    for u in all {
        let us = Some(&u);
        if js::get(us, "deleted") == Some(&Value::Bool(true)) || js::get(us, "is_bot") == Some(&Value::Bool(true)) || js::to_string(js::get(us, "id")) == "USLACKBOT" {
            continue;
        }
        if let Some(f) = filter.as_deref().filter(|f| !f.is_empty()) {
            let profile = js::get(us, "profile");
            let fields = [js::get(us, "name"), js::get(profile, "real_name"), js::get(profile, "email")];
            let mut hit = false;
            for field in fields {
                // `None` (passed on as it is) where rs/src/js.rs is not sure of the lower case.
                if resolve::lower_name(&text(field, ""))?.includes(f).ok_or(Fail::HandBack)? {
                    hit = true;
                    break;
                }
            }
            if !hit {
                continue;
            }
        }
        members.push(u);
    }
    cli::slice_to(&mut members, js::to_number(Some(&o.limit)));
    match o.format {
        Format::Jsonl => return Ok(members.iter().map(js::stringify).collect()),
        Format::Yaml => {
            let mut lines = Vec::new();
            for u in &members {
                lines.push("---".to_string());
                if let Value::Object(m) = u {
                    for k in js::key_order(m) {
                        lines.push(format!("{k}: {}", yaml_val(&m[k.as_str()], "")));
                    }
                }
            }
            return Ok(lines);
        }
        Format::Text => {}
    }
    let mut local = LocalZone { cfg: api.cfg(), zone: None };
    let my_team = if members.is_empty() { String::new() } else { text(raw.first().map(record).as_ref().and_then(|f| f.get("team_id")), "") };
    let mut lines = Vec::new();
    for u in &members {
        let us = Some(u);
        let profile = js::get(us, "profile");
        let handle = text(js::get(us, "name"), &js::to_string(js::get(us, "id")));
        let id = text(js::get(us, "id"), "");
        let names = other_names(text_or_empty(js::get(profile, "display_name")), text_or_empty(js::get(profile, "real_name")), &handle);
        let email = text_or_empty(js::get(profile, "email"));
        let tz = text(js::get(us, "tz"), "");
        let tz_part = if !tz.is_empty() && tz != local.get() { tz } else { String::new() };
        let team = text(js::get(us, "team_id"), "");
        let kind = if js::get(us, "is_stranger") == Some(&Value::Bool(true)) || (!my_team.is_empty() && !team.is_empty() && team != my_team) {
            format!("external:{}", if team.is_empty() { "?" } else { &team })
        } else if js::get(us, "is_ultra_restricted") == Some(&Value::Bool(true)) {
            "single-channel guest".into()
        } else if js::get(us, "is_restricted") == Some(&Value::Bool(true)) {
            "guest".into()
        } else {
            String::new()
        };
        let meta = [email, tz_part].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("  ");
        let meta = if meta.is_empty() { meta } else { format!("  {meta}") };
        let kind = if kind.is_empty() { kind } else { format!("  [{kind}]") };
        lines.push(format!("@{handle}  {id}  {}{meta}{kind}", names.join(" / ")));
    }
    Ok(lines)
}

/// The inline `user get` handler. resolveUserId's error is printed by the
/// handler itself (message, exit 1), the same as yargs' `.fail` prints it.
fn answer_get(api: &Api, token: &str, cookie: Option<&str>, user: &str) -> Result<Vec<String>, Fail> {
    let r = if user.starts_with('@') { user.to_string() } else { format!("@{user}") };
    let user_id = resolve::resolve_user_id(api, token, &r, cookie)?;
    let resp = api.get(token, "users.info", &[("user", user_id.as_str())], cookie)?;
    let u = record(js::get(Some(&resp), "user").unwrap_or(&Value::Null));
    let us = Some(&u);
    let profile = js::get(us, "profile");
    let handle = text(js::get(us, "name"), &user_id);
    let id = text(js::get(us, "id"), &user_id);
    let names = other_names(text_or_empty(js::get(profile, "display_name")), text_or_empty(js::get(profile, "real_name")), &handle);
    let tz = text(js::get(us, "tz"), "");
    let mut lines = vec![format!("@{handle}  {id}")];
    if !names.is_empty() {
        lines.push(format!("name:  {}", names.join(" / ")));
    }
    for (label, key) in [("email: ", "email"), ("phone: ", "phone"), ("title: ", "title")] {
        let v = text_or_empty(js::get(profile, key));
        if !v.is_empty() {
            lines.push(format!("{label}{v}"));
        }
    }
    if !tz.is_empty() && tz != local_zone(api.cfg()) {
        lines.push(format!("tz:    {tz}"));
    }
    Ok(lines)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::yargs::handler_argv;

    fn ls(a: &[&str]) -> Option<LsOpts> {
        handler_argv(&[&["user", "ls"], a].concat()).and_then(|argv| ls_opts(&argv))
    }

    #[test]
    fn values() {
        let o = ls(&["-n", "3", "--filter=al", "--format", "yaml", "--external", "--workspace", "w"]).unwrap();
        assert_eq!((js::to_string(Some(&o.limit)), o.filter, &o.format, o.external), ("3".into(), Some(Value::from("al")), &Format::Yaml, true));
        assert_eq!(ls(&["--json", "--format", "yaml"]).unwrap().format, Format::Jsonl);
        assert_eq!(ls(&[]).unwrap().format, Format::Text);
        assert!(!ls(&["--external", "false"]).unwrap().external);
        assert_eq!(js::to_string(Some(&ls(&["-n", "-1"]).unwrap().limit)), "-1");
        assert_eq!(ls(&["--filter", "a", "--filter", "b"]).unwrap().filter, Some(serde_json::json!(["a", "b"])));
        let get = |a: &[&str]| handler_argv(&[&["user", "get"], a].concat()).and_then(|argv| get_opts(&argv));
        assert_eq!(get(&["@alice"]).as_deref(), Some("@alice"));
    }

    #[test]
    fn yaml_as_the_typescript_writes_it() {
        let u: Value = serde_json::from_str(r#"{"a":"x\ny","b":[1,{"c":null}],"d":{"e":[]},"f":1.5,"g":true}"#).unwrap();
        let m = u.as_object().unwrap();
        let lines: Vec<String> = js::key_order(m).into_iter().map(|k| format!("{k}: {}", yaml_val(&m[k.as_str()], ""))).collect();
        assert_eq!(lines, ["a: |\n  x\n  y", "b: \n  - 1\n  - \n    c: null", "d: \n  e: ", "f: 1.5", "g: true"]);
    }
}
