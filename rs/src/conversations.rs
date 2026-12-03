//! A channel's or a thread's messages, as ts/slack.ts fetches them (history,
//! replies, repliesPage: every response's messages get their line breaks
//! back at the fetch, ts/newlines.ts) and ts/cli.ts reads a whole thread
//! (wholeThread).

use crate::api::{Api, Fail};
use crate::{js, newlines};
use serde_json::{Map, Value};

/// A history/replies response with the newline repair of ts/slack.ts
/// repairMessages.
fn repaired(mut resp: Value) -> Result<Value, Fail> {
    newlines::repair_messages(&mut resp).map_err(|_| Fail::HandBack)?;
    Ok(resp)
}

/// `asArray(resp.messages).map(asRecord)`: anything but an object reads as `{}`.
pub fn records(resp: &Value) -> Vec<Value> {
    js::array(js::get(Some(resp), "messages")).iter().map(|m| if m.is_object() { m.clone() } else { Value::Object(Map::new()) }).collect()
}

/// ts/slack.ts history(token, channel, limit, undefined, undefined, cookie);
/// `limit` as `String(limit)` writes it.
pub fn history(api: &Api, token: &str, channel: &str, limit: &str, cookie: Option<&str>) -> Result<Value, Fail> {
    repaired(api.get(token, "conversations.history", &[("channel", channel), ("limit", limit)], cookie)?)
}

/// ts/slack.ts history(token, channel, limit, oldest, cursor, cookie), each
/// of `oldest` and `cursor` sent when given.
pub fn history_page(api: &Api, token: &str, channel: &str, limit: &str, oldest: Option<&str>, cursor: Option<&str>, cookie: Option<&str>) -> Result<Value, Fail> {
    let mut params = vec![("channel", channel), ("limit", limit)];
    if let Some(o) = oldest {
        params.push(("oldest", o));
    }
    if let Some(c) = cursor {
        params.push(("cursor", c));
    }
    repaired(api.get(token, "conversations.history", &params, cookie)?)
}

/// ts/slack.ts repliesPage(token, channel, ts, { oldest, cursor }, cookie):
/// 200 a page, from after `oldest`.
pub fn replies_after(api: &Api, token: &str, channel: &str, ts: &str, oldest: &str, cursor: Option<&str>, cookie: Option<&str>) -> Result<Value, Fail> {
    let mut params = vec![("channel", channel), ("ts", ts), ("limit", "200"), ("oldest", oldest)];
    if let Some(c) = cursor {
        params.push(("cursor", c));
    }
    repaired(api.get(token, "conversations.replies", &params, cookie)?)
}

/// ts/slack.ts replies(token, channel, ts, limit, cookie).
pub fn replies(api: &Api, token: &str, channel: &str, ts: &str, limit: &str, cookie: Option<&str>) -> Result<Value, Fail> {
    repaired(api.get(token, "conversations.replies", &[("channel", channel), ("ts", ts), ("limit", limit)], cookie)?)
}

/// ts/slack.ts repliesPage(token, channel, ts, { cursor }, cookie): 200 a page.
pub fn replies_page(api: &Api, token: &str, channel: &str, ts: &str, cursor: Option<&str>, cookie: Option<&str>) -> Result<Value, Fail> {
    let mut params = vec![("channel", channel), ("ts", ts), ("limit", "200")];
    if let Some(c) = cursor {
        params.push(("cursor", c));
    }
    repaired(api.get(token, "conversations.replies", &params, cookie)?)
}

/// ts/cli.ts wholeThread: every message of a thread, every page, each ts
/// once (`o.ts === m.ts`: messages without a ts count as one), or an error
/// past 200 pages.
pub fn whole_thread(api: &Api, token: &str, channel: &str, ts: &str, cookie: Option<&str>) -> Result<Vec<Value>, Fail> {
    let mut out: Vec<Value> = Vec::new();
    let mut cursor: Option<String> = None;
    for _ in 0..200 {
        let r = replies_page(api, token, channel, ts, cursor.as_deref(), cookie)?;
        for m in records(&r) {
            if !out.iter().any(|o| js::strict_eq(js::get(Some(o), "ts"), js::get(Some(&m), "ts"))) {
                out.push(m);
            }
        }
        // String(asRecord(r.response_metadata).next_cursor ?? "") || undefined
        let next = js::to_string(js::coalesce(js::get(js::get(Some(&r), "response_metadata"), "next_cursor"), Some(&Value::String(String::new()))));
        if next.is_empty() {
            return Ok(out);
        }
        cursor = Some(next);
    }
    Err(Fail::Error("thread has more than 200 pages: refusing to return it partially".into()))
}
