//! `slack user ls` and `slack user get` (group alias `usr`; `ls` also as
//! `list`): the inline handlers of ts/cli.ts. Every shape not parsed here is
//! handed back. tests/parity/channels-users.test.ts holds the proof.

use crate::api::{Api, Fail};
use crate::channel::{list_conversations, record};
use crate::cli::{self, Kind, Opt, GLOBAL};
use crate::resolve::{self, elements, next_cursor};
use crate::{identity, js, out, tz};
use serde_json::Value;

const LIMIT: Opt = Opt { names: &["--limit", "-n"], kind: Kind::Number };
const FILTER: Opt = Opt { names: &["--filter", "-f"], kind: Kind::Name };
const FORMAT: Opt = Opt { names: &["--format"], kind: Kind::Name };
const JSON: Opt = Opt { names: &["--json"], kind: Kind::Flag };
const EXTERNAL: Opt = Opt { names: &["--external"], kind: Kind::Flag };

#[derive(Debug, PartialEq)]
enum Format {
    Text,
    Jsonl,
    Yaml,
}

struct LsOpts {
    limit: usize,
    filter: Option<String>,
    format: Format,
    external: bool,
    workspace: Option<String>,
}

/// `user ls`'s argument shapes; `None` hands the invocation back.
fn parse_ls(args: &[String]) -> Option<LsOpts> {
    let p = cli::parse(args, &[&LIMIT, &FILTER, &FORMAT, &JSON, &EXTERNAL, &GLOBAL[0], &GLOBAL[1]], 0)?;
    let format = match (p.values[3].is_some(), p.values[2].as_deref().unwrap_or("text")) {
        (true, "text" | "jsonl" | "yaml") | (_, "jsonl") => Format::Jsonl,
        (_, "text") => Format::Text,
        (_, "yaml") => Format::Yaml,
        _ => return None,
    };
    Some(LsOpts {
        limit: p.values[0].as_deref().map_or(Some(200), |v| v.parse().ok())?,
        filter: p.values[1].clone(),
        format,
        external: p.values[4].is_some(),
        workspace: p.values[5].clone(),
    })
}

struct GetOpts {
    user: String,
    workspace: Option<String>,
}

/// `user get <user>`'s argument shapes.
fn parse_get(args: &[String]) -> Option<GetOpts> {
    let p = cli::parse(args, &[&GLOBAL[0], &GLOBAL[1]], 1)?;
    Some(GetOpts { user: p.positionals.into_iter().next()?, workspace: p.values[0].clone() })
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
/// there, unless the JavaScript may have seen something else (a body this
/// binary could not read).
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
    let mut extra: Vec<String> = Vec::new();
    for c in &shared {
        let id = js::to_string(js::get(Some(c), "id"));
        match list_conversation_members(api, token, &id, cookie) {
            Ok(ids) => {
                for id in ids {
                    // A member id that is not a string would travel on as
                    // another type.
                    let Value::String(id) = id else { return Err(Fail::HandBack) };
                    if !known.contains(&id) && !extra.contains(&id) {
                        extra.push(id);
                    }
                }
            }
            Err(e) => skip_or_hand_back(e)?,
        }
    }
    for id in &extra {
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
/// (`Intl.DateTimeFormat().resolvedOptions().timeZone`).
struct LocalZone<'c> {
    cfg: &'c crate::config::Config,
    zone: Option<&'static str>,
}

impl LocalZone<'_> {
    fn get(&mut self) -> Result<&'static str, Fail> {
        if self.zone.is_none() {
            self.zone = Some(tz::local_zone(self.cfg).map_err(|_| Fail::HandBack)?);
        }
        Ok(self.zone.unwrap_or_default())
    }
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
fn ls(api: &Api, token: &str, cookie: Option<&str>, o: &LsOpts) -> Result<Vec<String>, Fail> {
    // `argv.filter?.toLowerCase()` comes after users.list there; it has no
    // effect of its own, so an uncertain one declines before any request.
    let filter = o.filter.as_deref().map(resolve::lower).transpose()?;
    let raw = list_users(api, token, cookie)?;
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
    members.truncate(o.limit);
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
        let tz_part = if !tz.is_empty() && tz != local.get()? { tz } else { String::new() };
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
fn get(api: &Api, token: &str, cookie: Option<&str>, o: &GetOpts) -> Result<Vec<String>, Fail> {
    let r = if o.user.starts_with('@') { o.user.clone() } else { format!("@{}", o.user) };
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
    if !tz.is_empty() && tz != tz::local_zone(api.cfg()).map_err(|_| Fail::HandBack)? {
        lines.push(format!("tz:    {tz}"));
    }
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
        let o = parse_ls(&args(&["-n", "3", "--filter=al", "--format", "yaml", "--external", "--workspace", "w"])).unwrap();
        assert_eq!((o.limit, o.filter.as_deref(), &o.format, o.external, o.workspace.as_deref()), (3, Some("al"), &Format::Yaml, true, Some("w")));
        assert_eq!(parse_ls(&args(&["--json", "--format", "yaml"])).unwrap().format, Format::Jsonl);
        assert_eq!(parse_ls(&args(&[])).unwrap().format, Format::Text);
        for bad in [&["x"][..], &["--format", "csv"], &["--json", "--format", "csv"], &["-n", "-1"], &["--external", "true"]] {
            assert!(parse_ls(&args(bad)).is_none(), "{bad:?}");
        }
        assert_eq!(parse_get(&args(&["@alice"])).unwrap().user, "@alice");
        assert!(parse_get(&args(&[])).is_none());
    }

    #[test]
    fn yaml_as_the_typescript_writes_it() {
        let u: Value = serde_json::from_str(r#"{"a":"x\ny","b":[1,{"c":null}],"d":{"e":[]},"f":1.5,"g":true}"#).unwrap();
        let m = u.as_object().unwrap();
        let lines: Vec<String> = js::key_order(m).into_iter().map(|k| format!("{k}: {}", yaml_val(&m[k.as_str()], ""))).collect();
        assert_eq!(lines, ["a: |\n  x\n  y", "b: \n  - 1\n  - \n    c: null", "d: \n  e: ", "f: 1.5", "g: true"]);
    }
}
