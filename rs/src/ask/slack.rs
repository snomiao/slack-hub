//! The ts/slack.ts calls `ask` and `poll` make, as they make them: the
//! reads with the newline repair at the fetch, and the plain writes (no
//! `blocks`, so the stored text reads back as it was posted).

use super::poll_model::{reactions_of, Reaction};
use crate::api::{Api, Fail};
use crate::send::post_with_metadata;
use crate::{js, newlines, out};
use serde_json::{json, Map, Value};

/// `asArray(resp.messages).map(asRecord)`.
pub fn messages(resp: &Value) -> Vec<Value> {
    js::array(js::get(Some(resp), "messages")).iter().map(|m| if m.is_object() { m.clone() } else { json!({}) }).collect()
}

fn repaired(mut resp: Value) -> Result<Value, Fail> {
    newlines::repair_messages(&mut resp).map_err(|_| Fail::HandBack)?;
    Ok(resp)
}

/// history(token, channel, limit, oldest, undefined, cookie, inclusive).
pub fn history(api: &Api, token: &str, channel: &str, limit: &str, oldest: Option<&str>, cookie: Option<&str>, inclusive: bool) -> Result<Value, Fail> {
    let mut params = vec![("channel", channel), ("limit", limit)];
    if let Some(o) = oldest {
        params.push(("oldest", o));
    }
    if inclusive {
        params.push(("inclusive", "true"));
    }
    repaired(api.get(token, "conversations.history", &params, cookie)?)
}

/// replies(token, channel, ts, limit, cookie).
pub fn replies(api: &Api, token: &str, channel: &str, ts: &str, limit: &str, cookie: Option<&str>) -> Result<Value, Fail> {
    repaired(api.get(token, "conversations.replies", &[("channel", channel), ("ts", ts), ("limit", limit)], cookie)?)
}

/// repliesPage(token, channel, ts, { oldest, cursor }, cookie): 200 a page.
pub fn replies_page(api: &Api, token: &str, channel: &str, ts: &str, oldest: &str, cursor: Option<&str>, cookie: Option<&str>) -> Result<Value, Fail> {
    let mut params = vec![("channel", channel), ("ts", ts), ("limit", "200"), ("oldest", oldest)];
    if let Some(c) = cursor {
        params.push(("cursor", c));
    }
    repaired(api.get(token, "conversations.replies", &params, cookie)?)
}

/// send(token, channel, text, threadTs, false, cookie, plain, metadata):
/// `resp.ts ?? ""`.
pub fn send_plain(api: &Api, token: &str, channel: &str, text: &str, thread_ts: Option<&str>, cookie: Option<&str>, metadata: Option<Value>) -> Result<Value, Fail> {
    out::commit_write("chat.postMessage");
    let mut body = Map::new();
    body.insert("channel".into(), json!(channel));
    body.insert("text".into(), json!(text));
    if let Some(t) = thread_ts {
        body.insert("thread_ts".into(), json!(t));
    }
    let resp = post_with_metadata(api, token, "chat.postMessage", body, metadata, cookie)?;
    Ok(js::coalesce(js::get(Some(&resp), "ts"), None).cloned().unwrap_or_else(|| json!("")))
}

/// editMessage(token, channel, ts, text, cookie, plain).
pub fn edit_plain(api: &Api, token: &str, channel: &str, ts: &Value, text: &str, cookie: Option<&str>) -> Result<(), Fail> {
    out::commit_write("chat.update");
    api.post(token, "chat.update", &json!({ "channel": channel, "ts": ts, "text": text }), cookie).map(|_| ())
}

/// reactionAdd.
pub fn reaction_add(api: &Api, token: &str, channel: &str, ts: &Value, name: &str, cookie: Option<&str>) -> Result<(), Fail> {
    out::commit_write("reactions.add");
    api.post(token, "reactions.add", &json!({ "channel": channel, "timestamp": ts, "name": name }), cookie).map(|_| ())
}

/// reactionRemove.
pub fn reaction_remove(api: &Api, token: &str, channel: &str, ts: &Value, name: &str, cookie: Option<&str>) -> Result<(), Fail> {
    out::commit_write("reactions.remove");
    api.post(token, "reactions.remove", &json!({ "channel": channel, "timestamp": ts, "name": name }), cookie).map(|_| ())
}

/// reactionsGet.
pub fn reactions_get(api: &Api, token: &str, channel: &str, ts: &str, cookie: Option<&str>) -> Result<Vec<Reaction>, Fail> {
    let resp = api.get(token, "reactions.get", &[("channel", channel), ("timestamp", ts), ("full", "true")], cookie)?;
    reactions_of(&resp).map_err(|_| Fail::HandBack)
}

/// userLocale: the person's Slack locale; `None` when it cannot be read.
pub fn user_locale(api: &Api, token: &str, user_id: &str, cookie: Option<&str>) -> Result<Option<String>, Fail> {
    match api.get(token, "users.info", &[("user", user_id), ("include_locale", "true")], cookie) {
        Ok(r) => Ok(js::get(js::get(Some(&r), "user"), "locale").and_then(Value::as_str).map(str::to_string)),
        Err(Fail::HandBack) => Err(Fail::HandBack),
        Err(_) => Ok(None),
    }
}

/// An error's message (`e instanceof Error ? e.message : String(e)`); what
/// only the JavaScript could say is a hand-back (after a write: the note
/// that says so).
pub fn message(e: Fail) -> String {
    match e {
        Fail::HandBack => out::hand_back(),
        e => e.message(),
    }
}
