//! `slack drafts` (ls, new, get, edit, delete): message drafts through the
//! desktop session's `drafts.*` API, as the yargs handlers in ts/cli.ts and
//! cmdDrafts / cmdDraftGet do it. `new` posts with no confirm gate (as the
//! TypeScript does); `edit` and `delete` are gated on the draft's text.

use crate::api::Api;
use crate::cache::Cache;
use crate::config::{Config, HandBack};
use crate::middleware::Ready;
use crate::msgfmt::{self, Fmt};
use crate::send::{arg_str, Stop};
use crate::session::{self, ChLabels};
use crate::yargs::Argv;
use crate::{cli, gate, js, out, resolve, urlguard, writers};
use serde_json::Value;

/// ts/cli.ts blocksToText: the text of rich-text blocks, trimmed.
fn blocks_to_text(blocks: &[Value]) -> String {
    fn walk(node: &Value, parts: &mut String) {
        match node {
            Value::String(s) => parts.push_str(s),
            Value::Array(a) => a.iter().for_each(|n| walk(n, parts)),
            Value::Object(o) => {
                if let Some(Value::String(t)) = o.get("text") {
                    parts.push_str(t);
                    return;
                }
                if o.get("type").and_then(Value::as_str) == Some("link") {
                    if let Some(Value::String(u)) = o.get("url") {
                        parts.push_str(u);
                        return;
                    }
                }
                match (o.get("elements"), o.get("content")) {
                    (Some(e @ Value::Array(_)), _) => walk(e, parts),
                    (_, Some(c @ Value::Array(_))) => walk(c, parts),
                    _ => {}
                }
            }
            _ => {}
        }
    }
    let mut parts = String::new();
    for b in blocks {
        walk(b, &mut parts);
    }
    js::trim(&parts).to_string()
}

/// ts/cli.ts draftChannelId.
fn draft_channel_id(d: &Value) -> String {
    let dest = js::array(js::get(Some(d), "destinations")).first();
    let v = js::coalesce(js::coalesce(js::coalesce(js::get(dest, "channel_id"), js::get(Some(d), "channel_id")), js::get(Some(d), "channel")), None);
    v.map_or_else(String::new, |v| js::to_string(Some(v)))
}

/// ts/cli.ts draftText.
fn draft_text(d: &Value) -> String {
    let t = blocks_to_text(js::array(js::get(Some(d), "blocks")));
    if !t.is_empty() {
        return t;
    }
    js::get(Some(d), "text").and_then(Value::as_str).unwrap_or("(no text)").to_string()
}

/// The drafts of a drafts.list answer, each as `asRecord` reads it.
fn drafts_of(v: Option<&Value>) -> Vec<Value> {
    js::array(v).iter().map(|d| if d.is_object() { d.clone() } else { Value::Object(Default::default()) }).collect()
}

/// `drafts.find((x) => String(x.id) === id)`.
fn find_draft(resp: &Value, id: &str) -> Option<Value> {
    drafts_of(js::get(Some(resp), "drafts")).into_iter().find(|d| js::to_string(js::get(Some(d), "id")) == id)
}

/// `resolveDateMarkup(await resolveMentions(token, text, cache))`: mentions
/// looked up without a cookie, through the command's one Map.
fn resolved(fmt: &mut Fmt, token: &str, text: &str) -> Result<String, HandBack> {
    if !msgfmt::mentions_safe(text) {
        return Err(HandBack);
    }
    Ok(msgfmt::resolve_date_markup(&fmt.resolve_mentions(token, text, None)))
}

fn fail(e: Stop) -> ! {
    match e {
        Stop::HandBack => out::hand_back(),
        Stop::Error(m) => cli::fail(&m),
    }
}

/// The API client, the token and the cookie a drafts handler works with.
fn client(ready: &Ready) -> (Api<'_>, String, Option<&str>) {
    let token = crate::send::token_of(ready);
    ready.tok();
    let Ok(api) = Api::new(&ready.cfg) else { out::hand_back() };
    (api, token, ready.cookie.as_deref())
}

/// A boolean option as JavaScript tests it; given twice, `given_twice`.
fn flag(argv: &Argv, key: &str) -> bool {
    match argv.get(key) {
        Some(Value::Array(_)) => crate::send::given_twice(key),
        v => js::truthy(v),
    }
}

fn cache(cfg: &Config) -> Cache {
    Cache::new(cfg.home().join(".config").join("slack-cli").join("cache.json"))
}

/// `slack drafts [ls]`: cmdDrafts.
pub fn ls(ready: &Ready, argv: &Argv) -> ! {
    let all = flag(argv, "all");
    let (api, token, cookie) = client(ready);
    let token = token.as_str();
    match cmd_drafts(&api, &ready.cfg, token, cookie, all) {
        Ok(()) => out::exit(0),
        Err(e) => fail(e),
    }
}

fn cmd_drafts(api: &Api, cfg: &Config, token: &str, cookie: Option<&str>, show_all: bool) -> Result<(), Stop> {
    let resp = session::list_drafts(api, token, cookie)?;
    let list = js::coalesce(js::coalesce(js::get(Some(&resp), "drafts"), js::get(Some(&resp), "messages")), None);
    let all: Vec<Value> = drafts_of(list).into_iter().filter(|d| js::get(Some(d), "is_deleted") != Some(&Value::Bool(true))).collect();
    let drafts: Vec<&Value> = all.iter().filter(|d| show_all || js::get(Some(d), "is_sent") != Some(&Value::Bool(true))).collect();
    if drafts.is_empty() {
        out::out(if show_all { "No drafts." } else { "No pending drafts. Run with --all to include sent." });
        return Ok(());
    }
    let me = session::session_user_id(api, token, cookie)?;
    let mut labels = ChLabels::new(api, token, cookie, &me);
    let mut fmt = Fmt::new(api, cache(cfg));
    for d in drafts {
        let channel_id = draft_channel_id(d);
        let text = draft_text(d);
        let ts = js::to_number(js::coalesce(js::coalesce(js::get(Some(d), "date_created"), js::get(Some(d), "date_create")), Some(&Value::from(0))));
        let stamp = if ts != 0.0 && !ts.is_nan() { writers::format_ymd_hms_utc(ts) } else { "?".into() };
        let label = labels.label(&channel_id)?;
        let id = js::get(Some(d), "id").and_then(Value::as_str).unwrap_or("");
        let sent = if js::get(Some(d), "is_sent") == Some(&Value::Bool(true)) { "  [SENT]" } else { "" };
        let body = resolved(&mut fmt, token, &text)?;
        out::out_held(&format!("-- {id}  {label}  [{stamp}]{sent}"));
        for line in body.split('\n') {
            out::out_held(&format!("   {line}"));
        }
    }
    Ok(())
}

/// `slack drafts get <id>`: cmdDraftGet.
pub fn get(ready: &Ready, argv: &Argv) -> ! {
    let id = arg_str(argv, "id").unwrap_or_default();
    let (api, token, cookie) = client(ready);
    let token = token.as_str();
    match cmd_draft_get(&api, &ready.cfg, token, cookie, &id) {
        Ok(()) => out::exit(0),
        Err(e) => fail(e),
    }
}

fn cmd_draft_get(api: &Api, cfg: &Config, token: &str, cookie: Option<&str>, draft_id: &str) -> Result<(), Stop> {
    let resp = session::list_drafts(api, token, cookie)?;
    let Some(d) = find_draft(&resp, draft_id) else {
        out::err(&format!("Draft not found: {draft_id}"));
        out::exit(1)
    };
    let me = session::session_user_id(api, token, cookie)?;
    let mut labels = ChLabels::new(api, token, cookie, &me);
    let channel_id = draft_channel_id(&d);
    let text = draft_text(&d);
    let ts = js::to_number(js::coalesce(js::get(Some(&d), "date_created"), Some(&Value::from(0))));
    let updated = js::to_string(js::coalesce(js::get(Some(&d), "last_updated_ts"), Some(&Value::from("?"))));
    let label = labels.label(&channel_id)?;
    let body = resolved(&mut Fmt::new(api, cache(cfg)), token, &text)?;
    out::out(&format!("id:      {}", js::to_string(js::get(Some(&d), "id"))));
    out::out(&format!("channel: {label}  ({channel_id})"));
    out::out(&format!("created: {}", if ts != 0.0 && !ts.is_nan() { writers::format_ymd_hms_utc(ts) } else { "?".into() }));
    out::out(&format!("updated: {}", writers::format_ymd_hms_utc(js::string_to_number(updated.split('.').next().unwrap_or("")))));
    out::out(&format!("status:  {}", if js::get(Some(&d), "is_sent") == Some(&Value::Bool(true)) { "sent" } else { "pending" }));
    out::out("---");
    out::out(&body);
    Ok(())
}

/// `(argv.text as string[]).join(" ")`; `None` (hand back) unless it is an
/// array of strings.
fn joined_text(argv: &Argv) -> String {
    match argv.get("text") {
        Some(Value::Array(a)) => a.iter().map(|v| if v.is_null() { String::new() } else { js::to_string(Some(v)) }).collect::<Vec<_>>().join(" "),
        // yargs always gives `[text..]` as a list.
        v => js::to_string(v),
    }
}

/// guardUrlBoundaries(text, allow, console.error, { sides: ["after"],
/// markdown: false }): drafts link a URL glued before it, but one that runs
/// into text after it would be cut at a guess.
fn guard(text: &str, allow: bool) {
    let mut warn = |m: &str| out::err(m);
    if let Err(m) = urlguard::guard_url_boundaries(text, allow, &mut warn, &[urlguard::Side::After], false) {
        cli::fail(&m)
    }
}

/// `asRecord(resp.draft).id ?? "?"` as a template writes it.
fn draft_id_of(resp: &Value) -> String {
    js::to_string(js::coalesce(js::get(js::get(Some(resp), "draft"), "id"), Some(&Value::from("?"))))
}

/// `slack drafts new <channel> [text..]` (`save`).
pub fn new(ready: &Ready, argv: &Argv) -> ! {
    let (channel, text, allow) = (arg_str(argv, "channel").unwrap_or_default(), joined_text(argv), flag(argv, "allow-url-adjacent"));
    let (api, token, cookie) = client(ready);
    let token = token.as_str();
    if text.is_empty() {
        out::err("Usage: slack drafts new <#channel|@user> <text>");
        out::exit(2)
    }
    guard(&text, allow);
    let channel_id = match resolve::resolve_channel(&api, token, &channel, cookie) {
        Ok(c) => c,
        Err(e) => fail(e.into()),
    };
    out::commit_write("drafts.create");
    match session::create_draft(&api, token, &channel_id, &text, cookie) {
        Ok(resp) => out::out(&format!("✓ Draft created (id: {})", draft_id_of(&resp))),
        Err(e) => fail(e.into()),
    }
    out::exit(0)
}

/// `slack drafts edit <id> [text..]` (`update`).
pub fn edit(ready: &Ready, argv: &Argv) -> ! {
    let (id, text, allow) = (arg_str(argv, "id").unwrap_or_default(), joined_text(argv), flag(argv, "allow-url-adjacent"));
    let Some(code) = session::given_code(argv) else { out::hand_back() };
    let id = id.as_str();
    let (api, token, cookie) = client(ready);
    let token = token.as_str();
    if text.is_empty() {
        out::err("Usage: slack drafts edit <id> <new-text>");
        out::exit(2)
    }
    guard(&text, allow);
    let run = || -> Result<(), Stop> {
        let resp = session::list_drafts(&api, token, cookie)?;
        let Some(d) = find_draft(&resp, id) else {
            out::err(&format!("Draft not found: {id}"));
            out::exit(1)
        };
        let prev = draft_text(&d);
        let me = session::self_identity(&api, token, cookie)?;
        let expected = gate::safety_code(&[&prev, &text, me.as_ref().map_or("", |m| m.user_id.as_str())]);
        if !session::code_matches(code.as_ref(), &expected) {
            let mut lines = vec!["--- Editing draft as -------------------------".to_string(), gate::from_line(me.as_ref(), false, None)];
            lines.push("--- Current draft ----------------------------".into());
            lines.extend(prev.split('\n').map(|l| format!("  {l}")));
            lines.push("--- Replacing with ---------------------------".into());
            lines.extend(text.split('\n').map(|l| format!("  {l}")));
            lines.push("--------------------------------────────────".into());
            let clock = gate::clock_line(&ready.cfg, crate::quiet::now_ms(), None)?;
            gate::require_code(code.as_ref().map(|c| c.text.as_str()), &expected, &lines, clock.as_deref());
        }
        out::commit_write("drafts.update");
        let resp = session::update_draft(&api, token, id, &draft_channel_id(&d), &text, cookie)?;
        out::out(&format!("✓ Draft updated (id: {})", draft_id_of(&resp)));
        Ok(())
    };
    match run() {
        Ok(()) => out::exit(0),
        Err(e) => fail(e),
    }
}

/// `slack drafts delete <id>` (`rm`).
pub fn delete(ready: &Ready, argv: &Argv) -> ! {
    let id = arg_str(argv, "id").unwrap_or_default();
    let id = id.as_str();
    let Some(code) = session::given_code(argv) else { out::hand_back() };
    let (api, token, cookie) = client(ready);
    let token = token.as_str();
    let run = || -> Result<(), Stop> {
        let resp = session::list_drafts(&api, token, cookie)?;
        let Some(d) = find_draft(&resp, id) else {
            out::err(&format!("Draft not found: {id}"));
            out::exit(1)
        };
        let prev = draft_text(&d);
        let me = session::self_identity(&api, token, cookie)?;
        let expected = gate::safety_code(&[id, &prev, me.as_ref().map_or("", |m| m.user_id.as_str())]);
        if !session::code_matches(code.as_ref(), &expected) {
            let mut lines = vec!["─-- Deleting draft ───────────────────────────".to_string(), gate::from_line(me.as_ref(), false, None)];
            lines.push(format!("  id: {id}"));
            lines.extend(prev.split('\n').map(|l| format!("  {l}")));
            lines.push("--------------------------------────────────".into());
            let clock = gate::clock_line(&ready.cfg, crate::quiet::now_ms(), None)?;
            gate::require_code(code.as_ref().map(|c| c.text.as_str()), &expected, &lines, clock.as_deref());
        }
        out::commit_write("drafts.delete");
        session::delete_draft(&api, token, id, cookie)?;
        out::out(&format!("✓ Draft deleted (id: {id})"));
        Ok(())
    };
    match run() {
        Ok(()) => out::exit(0),
        Err(e) => fail(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn text_of_a_draft() {
        let d = json!({ "blocks": [{ "type": "rich_text", "elements": [{ "type": "rich_text_section", "elements": [
            { "type": "text", "text": "see " }, { "type": "link", "url": "https://x.example" }, { "type": "link", "url": "https://y.example", "text": "Y" },
            { "type": "user", "user_id": "U1" }, 5, "raw", { "content": [{ "text": " c " }] }
        ] }] }] });
        assert_eq!(draft_text(&d), "see https://x.exampleYraw c");
        assert_eq!(draft_text(&json!({ "blocks": [{ "text": { "x": 1 } }], "text": "plain" })), "plain");
        assert_eq!(draft_text(&json!({ "text": 5 })), "(no text)");
        assert_eq!(draft_channel_id(&json!({ "destinations": [{ "channel_id": "C1" }], "channel_id": "C2" })), "C1");
        assert_eq!(draft_channel_id(&json!({ "destinations": [null], "channel": 5 })), "5");
        assert_eq!(draft_channel_id(&json!({})), "");
        assert!(find_draft(&json!({ "drafts": [{ "x": 1 }] }), "undefined").is_some());
        assert!(find_draft(&json!({ "drafts": [{ "id": 12 }] }), "12").is_some());
    }
}
