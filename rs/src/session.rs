//! The desktop session's internal API as ts/slack.ts calls it for To-dos,
//! drafts and Lists (`saved.*`, `drafts.*`, `lists.records.list`, and the
//! session's `conversations.info` and `auth.test`), each a form POST through
//! `Api::post_session`; and what `todos`, `drafts` and `lists` share around
//! them: ts/slack.ts userName/userInfoPair, ts/cli.ts buildChLabelResolver,
//! the `--code` a gated command was given, and `randomUUID()`.

use crate::api::{Api, Res};
use crate::config::HandBack;
use crate::gate::SelfId;
use crate::js;
use crate::send::{Code, Stop};
use crate::urlguard::{self, RichText};
use crate::yargs::Argv;
use serde_json::{json, Value};
use std::collections::HashMap;

/// ts/slack.ts savedList: one page of a To-dos view.
pub fn saved_list(api: &Api, token: &str, filter: &str, limit: usize, cursor: Option<&str>, cookie: Option<&str>) -> Res {
    let limit = limit.to_string();
    let mut params = vec![("limit", limit.as_str())];
    if !filter.is_empty() {
        params.push(("filter", filter));
    }
    if let Some(c) = cursor.filter(|c| !c.is_empty()) {
        params.push(("cursor", c));
    }
    api.post_session(token, "saved.list", &params, cookie)
}

/// `asRecord(resp.response_metadata).next_cursor` when it is a string that
/// is not empty: the next page's cursor.
pub fn next_cursor(resp: &Value) -> Option<String> {
    js::get(js::get(Some(resp), "response_metadata"), "next_cursor").and_then(Value::as_str).filter(|c| !c.is_empty()).map(str::to_string)
}

/// ts/slack.ts SavedRef: the message a saved item points at.
pub struct SavedRef<'a> {
    pub channel: &'a str,
    pub ts: &'a str,
}

/// ts/slack.ts savedIds.
fn saved_ids<'a>(at: &SavedRef<'a>) -> Vec<(&'a str, &'a str)> {
    vec![("item_type", "message"), ("item_id", at.channel), ("ts", at.ts)]
}

/// ts/slack.ts savedAdd: `todo` false saves it without a checkbox; a `due`
/// (epoch seconds, as `String(due)` writes it) only when it is not 0.
pub fn saved_add(api: &Api, token: &str, at: &SavedRef, todo: bool, due: Option<f64>, cookie: Option<&str>) -> Res {
    let mut params = saved_ids(at);
    params.push(("todo_state", if todo { "to_do" } else { "saved" }));
    let due = due.filter(|d| *d != 0.0).map(js::num_to_string);
    if let Some(d) = &due {
        params.push(("date_due", d));
    }
    api.post_session(token, "saved.add", &params, cookie)
}

/// ts/slack.ts savedUpdate: `mark`, then the kind (`todo`), then `due` (0
/// clears it), each only when given.
pub fn saved_update(api: &Api, token: &str, at: &SavedRef, mark: Option<&str>, todo: Option<bool>, due: Option<f64>, cookie: Option<&str>) -> Res {
    let mut params = saved_ids(at);
    if let Some(m) = mark {
        params.push(("mark", m));
    }
    if let Some(t) = todo {
        params.push(("todo_state", if t { "to_do" } else { "saved" }));
    }
    let due = due.map(js::num_to_string);
    if let Some(d) = &due {
        params.push(("date_due", d));
    }
    api.post_session(token, "saved.update", &params, cookie)
}

/// ts/slack.ts savedDelete.
pub fn saved_delete(api: &Api, token: &str, at: &SavedRef, cookie: Option<&str>) -> Res {
    api.post_session(token, "saved.delete", &saved_ids(at), cookie)
}

/// ts/slack.ts listDrafts.
pub fn list_drafts(api: &Api, token: &str, cookie: Option<&str>) -> Res {
    api.post_session(token, "drafts.list", &[], cookie)
}

/// The `blocks` field of a draft write: the text as one rich_text section,
/// every URL a link (linkifyRichText).
fn draft_blocks(text: &str) -> String {
    let elements: Vec<Value> = urlguard::linkify_rich_text(text).iter().map(RichText::to_json).collect();
    js::stringify(&json!([{ "type": "rich_text", "elements": [{ "type": "rich_text_section", "elements": elements }] }]))
}

fn destinations(channel_id: &str) -> String {
    js::stringify(&json!([{ "channel_id": channel_id }]))
}

/// ts/slack.ts createDraft.
pub fn create_draft(api: &Api, token: &str, channel_id: &str, text: &str, cookie: Option<&str>) -> Res {
    let id = random_uuid();
    let (dest, blocks) = (destinations(channel_id), draft_blocks(text));
    let params = [("client_msg_id", id.as_str()), ("destinations", &dest), ("blocks", &blocks), ("file_ids", "[]"), ("is_from_composer", "true")];
    api.post_session(token, "drafts.create", &params, cookie)
}

/// `(Date.now() / 1000).toFixed(6)`: what drafts.update and drafts.delete
/// take as the draft's new time.
fn now_ts() -> String {
    js::to_fixed(crate::tz::now_ms() / 1000.0, 6)
}

/// ts/slack.ts updateDraft.
pub fn update_draft(api: &Api, token: &str, draft_id: &str, channel_id: &str, text: &str, cookie: Option<&str>) -> Res {
    let (now, dest, blocks) = (now_ts(), destinations(channel_id), draft_blocks(text));
    let params = [("draft_id", draft_id), ("client_last_updated_ts", &now), ("destinations", &dest), ("blocks", &blocks), ("file_ids", "[]")];
    api.post_session(token, "drafts.update", &params, cookie)
}

/// ts/slack.ts deleteDraft.
pub fn delete_draft(api: &Api, token: &str, draft_id: &str, cookie: Option<&str>) -> Res {
    let now = now_ts();
    api.post_session(token, "drafts.delete", &[("draft_id", draft_id), ("client_last_updated_ts", &now)], cookie)
}

/// ts/slack.ts listRecords: one page of a List's rows.
pub fn list_records(api: &Api, token: &str, list_id: &str, limit: usize, cursor: Option<&str>, cookie: Option<&str>) -> Res {
    let limit = limit.to_string();
    let mut params = vec![("list_id", list_id), ("limit", limit.as_str())];
    if let Some(c) = cursor.filter(|c| !c.is_empty()) {
        params.push(("cursor", c));
    }
    api.post_session(token, "lists.records.list", &params, cookie)
}

/// ts/slack.ts authTestSession, as cmdDrafts and cmdDraftGet use it (in a
/// try/catch): `String(user_id ?? "")`, `""` when it fails.
pub fn session_user_id(api: &Api, token: &str, cookie: Option<&str>) -> Result<String, HandBack> {
    match api.post_session(token, "auth.test", &[], cookie) {
        Ok(resp) => Ok(js::coalesce(js::get(Some(&resp), "user_id"), None).map_or_else(String::new, |v| js::to_string(Some(v)))),
        Err(_) => Ok(String::new()),
    }
}

/// ts/cli.ts selfIdentity: who authScopes says the acting token is; `None`
/// when the lookup fails (the gate still renders). A field that is neither
/// a string nor null is taken as `String(x)` writes it. Never `Err`.
pub fn self_identity(api: &Api, token: &str, cookie: Option<&str>) -> Result<Option<SelfId>, Stop> {
    let text = |v: &Value| match v {
        Value::String(_) | Value::Null => v.clone(),
        other => Value::String(js::to_string(Some(other))),
    };
    match api.auth_scopes(token, cookie) {
        Ok(a) => Ok(SelfId::from_values(&text(&a.user_id), &text(&a.user), &text(&a.bot_id), &text(&a.team))),
        Err(_) => Ok(None),
    }
}

/// `x.length > 0` for a value that is truthy (a display name of any type).
fn length_positive(v: &Value) -> bool {
    match v {
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(_) => js::to_number(js::get(Some(v), "length")) > 0.0,
        _ => false,
    }
}

/// ts/slack.ts userName (and userInfoPair's display half, the same rule):
/// the display name, else the real name, else the handle, else the id; the
/// id when the lookup fails. As a template literal writes it.
pub fn user_name(api: &Api, token: &str, user_id: &str, cookie: Option<&str>) -> Result<String, HandBack> {
    let resp = match api.get(token, "users.info", &[("user", user_id)], cookie) {
        Ok(r) => r,
        Err(_) => return Ok(user_id.to_string()),
    };
    let user = js::get(Some(&resp), "user");
    if let Some(d) = js::get(js::get(user, "profile"), "display_name").filter(|d| js::truthy(Some(d)) && length_positive(d)) {
        return Ok(js::to_string(Some(d)));
    }
    Ok(match js::coalesce(js::coalesce(js::get(user, "real_name"), js::get(user, "name")), None) {
        Some(v) => js::to_string(Some(v)),
        None => user_id.to_string(),
    })
}

/// ts/cli.ts buildChLabelResolver: where a channel id points, as `#name`,
/// `@display` for a DM (`@self` for your own), the id when the lookup fails
/// (not remembered), `(unknown)` for no id.
pub struct ChLabels<'a> {
    api: &'a Api<'a>,
    token: &'a str,
    cookie: Option<&'a str>,
    me: String,
    seen: HashMap<String, String>,
}

impl<'a> ChLabels<'a> {
    pub fn new(api: &'a Api<'a>, token: &'a str, cookie: Option<&'a str>, me: &str) -> ChLabels<'a> {
        ChLabels { api, token, cookie, me: me.to_string(), seen: HashMap::new() }
    }

    pub fn label(&mut self, channel_id: &str) -> Result<String, HandBack> {
        if channel_id.is_empty() {
            return Ok("(unknown)".into());
        }
        if let Some(l) = self.seen.get(channel_id) {
            return Ok(l.clone());
        }
        let info = match self.api.post_session(self.token, "conversations.info", &[("channel", channel_id)], self.cookie) {
            Ok(i) => i,
            Err(_) => return Ok(channel_id.to_string()),
        };
        let ch = js::get(Some(&info), "channel");
        let label = if js::get(ch, "is_im") == Some(&Value::Bool(true)) {
            let uid = js::get(ch, "user").and_then(Value::as_str).unwrap_or("");
            if uid.is_empty() || uid == self.me {
                "@self".to_string()
            } else {
                // userInfoPair: with no cookie.
                format!("@{}", user_name(self.api, self.token, uid, None)?)
            }
        } else {
            format!("#{}", js::get(ch, "name").and_then(Value::as_str).unwrap_or(channel_id))
        };
        self.seen.insert(channel_id.to_string(), label.clone());
        Ok(label)
    }
}

/// `argv.code` as a gated command compares it (`argv.code !== code`):
/// `Some(None)` when not given; any value that is not a string (the array
/// of a repeated option, a number) as `String(x)` writes it, a text that
/// never matches. Always `Some`.
pub fn given_code(argv: &Argv) -> Option<Option<Code>> {
    match argv.get("code") {
        None | Some(Value::Null) => Some(None),
        Some(Value::String(c)) => Some(Some(Code { text: c.clone(), matchable: true })),
        Some(v) => Some(Some(Code { text: js::to_string(Some(v)), matchable: false })),
    }
}

/// `given !== expected` for a `given_code`.
pub fn code_matches(given: Option<&Code>, expected: &str) -> bool {
    given.is_some_and(|c| c.matchable && c.text == expected)
}

/// `s.padEnd(n)`: spaces up to `n` UTF-16 code units, never cut.
pub fn pad_end(s: &str, n: usize) -> String {
    let len = js::utf16_len(s);
    if len >= n {
        s.to_string()
    } else {
        format!("{s}{}", " ".repeat(n - len))
    }
}

/// `crypto.randomUUID()`: a version 4 UUID. The system's random source not
/// answering ends the command, as it ends bun.
pub fn random_uuid() -> String {
    use ring::rand::SecureRandom;
    let mut b = [0u8; 16];
    ring::rand::SystemRandom::new().fill(&mut b).expect("the system's random source");
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!("{}-{}-{}-{}-{}", &h[..8], &h[8..12], &h[12..16], &h[16..20], &h[20..])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helpers() {
        let u = random_uuid();
        assert_eq!(u.len(), 36);
        assert_eq!(&u[14..15], "4");
        assert!("89ab".contains(&u[19..20]));
        assert_eq!(pad_end("ab", 4), "ab  ");
        assert_eq!(pad_end("abcdefghij", 8), "abcdefghij");
        assert_eq!(pad_end("媒体", 8), "媒体      ");
        assert_eq!(
            draft_blocks("see https://x.example/a."),
            r#"[{"type":"rich_text","elements":[{"type":"rich_text_section","elements":[{"type":"text","text":"see "},{"type":"link","url":"https://x.example/a"},{"type":"text","text":"."}]}]}]"#
        );
        assert_eq!(destinations("C1"), r#"[{"channel_id":"C1"}]"#);
        assert!(length_positive(&json!({ "length": true })) && !length_positive(&json!({})) && !length_positive(&json!([])));
    }
}
