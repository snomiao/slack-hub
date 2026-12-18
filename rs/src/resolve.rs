//! Names to ids, as ts/slack.ts resolves them: `resolveChannel` (permalinks,
//! ids, `#name`, `@name`, the DM with a person), `resolveUserId`,
//! `searchUsers` with its Slack Connect DM scan, `userNotFoundError`, the DM
//! helpers, and ts/todo.ts `resolveChannelCached`.
//!
//! Each function returns what the TypeScript returns, or `Fail::Error` with
//! the message of the Error it throws (`Fail::RateLimit` for a
//! RateLimitError). Where the TypeScript fails in its runtime's words (a
//! `null` where it reads a property, a name that is not a string, a list
//! that is not one) the message is bun's TypeError. An id of another type
//! than a string goes on as `String(id)`. The one write is `open_dm`
//! (conversations.open), which commits first: see `out::commit_write`.

use crate::api::{Api, Fail};
use crate::cache::{Kind, Lookups};
use crate::target::parse_slack_permalink;
use crate::{js, out};
use serde_json::{json, Value};
use std::borrow::Cow;
use std::collections::HashSet;

/// ts/slack.ts CONNECT_SCAN_LIMIT.
const CONNECT_SCAN_LIMIT: usize = 200;

/// `/^[CDG][A-Z0-9]{8,}$/`: a conversation id.
pub fn is_channel_id(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 9 && matches!(b[0], b'C' | b'D' | b'G') && b[1..].iter().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
}

/// `/^[UW][A-Z0-9]{6,}$/`: a user id.
pub fn is_user_id(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 7 && matches!(b[0], b'U' | b'W') && b[1..].iter().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
}

/// `var.key` where `var` is an element of an array from Slack: a property
/// of an object, nothing on another value, and bun's TypeError on `null`.
fn prop<'v>(v: &'v Value, var: &str, key: &str) -> Result<Option<&'v Value>, Fail> {
    match v {
        Value::Null => Err(Fail::Error(format!("null is not an object (evaluating '{var}.{key}')"))),
        Value::Object(m) => Ok(m.get(key)),
        _ => Ok(None),
    }
}

/// `for (const x of v ?? [])`: an array's elements, none for null or
/// undefined, a string's characters (code points, each a string); anything
/// else is bun's TypeError.
pub fn elements(v: Option<&Value>) -> Result<Cow<'_, [Value]>, Fail> {
    match v {
        None | Some(Value::Null) => Ok(Cow::Borrowed(&[])),
        Some(Value::Array(a)) => Ok(Cow::Borrowed(a)),
        Some(Value::String(s)) => Ok(Cow::Owned(s.chars().map(|c| Value::String(c.to_string())).collect())),
        Some(Value::Number(_)) => Err(Fail::Error("number is not iterable".into())),
        Some(Value::Bool(b)) => Err(Fail::Error(format!("{b} is not iterable"))),
        Some(Value::Object(_)) => Err(Fail::Error("{} is not iterable".into())),
    }
}

/// `resp.response_metadata?.next_cursor ?? ""` when it is truthy, as
/// URLSearchParams writes it; `None` ends the paging.
pub fn next_cursor(resp: &Value) -> Option<String> {
    let c = js::coalesce(js::get(js::get(Some(resp), "response_metadata"), "next_cursor"), None);
    js::truthy(c).then(|| js::to_string(c))
}

/// `s.toLowerCase()` of a text typed on the command line, which the
/// resolvers compare others with. Never `Err`.
pub fn lower(s: &str) -> Result<String, Fail> {
    Ok(js::to_lower(s).unwrap_or_default())
}

/// `s.toLowerCase()` of a name from Slack, to compare with a typed one.
/// Never `Err`.
pub fn lower_name(s: &str) -> Result<js::Lower, Fail> {
    Ok(js::to_lower_sigma(s).unwrap_or(js::Lower { text: String::new(), sigma: false }))
}

/// `a === b`. Never `Err`.
pub fn same(a: &js::Lower, b: &str) -> Result<bool, Fail> {
    Ok(a.equals(b).unwrap_or(false))
}

/// ts/slack.ts normName: lower case, without `-`, `_` and white space.
fn norm(l: js::Lower) -> js::Lower {
    js::Lower { text: l.text.chars().filter(|&c| c != '-' && c != '_' && !js::is_space(c)).collect(), sigma: l.sigma }
}

/// normName of a name typed on the command line. Never `Err`.
pub fn norm_name(s: &str) -> Result<String, Fail> {
    Ok(norm(js::Lower { text: lower(s)?, sigma: false }).text)
}

/// `normName(v ?? "")` of a name from Slack: one that is not a string has
/// no toLowerCase (bun's TypeError).
fn norm_value(v: Option<&Value>) -> Result<js::Lower, Fail> {
    match js::coalesce(v, None) {
        None => Ok(js::Lower { text: String::new(), sigma: false }),
        Some(Value::String(s)) => Ok(norm(lower_name(s)?)),
        Some(_) => Err(Fail::Error("s.toLowerCase is not a function. (In 's.toLowerCase()', 's.toLowerCase' is undefined)".into())),
    }
}

/// ts/slack.ts memberMatches.
fn member_matches(u: &Value, name_norm: &str) -> Result<bool, Fail> {
    let n = norm_value(prop(u, "u", "name")?)?;
    let profile = prop(u, "u", "profile")?;
    let rn = norm_value(js::coalesce(prop(u, "u", "real_name")?, js::get(profile, "real_name")))?;
    let dn = norm_value(js::get(profile, "display_name"))?;
    Ok(same(&n, name_norm)? || same(&rn, name_norm)? || (!dn.text.is_empty() && same(&dn, name_norm)?))
}

/// A user id from Slack, as the callers carry it: a string. A truthy id of
/// another type goes on as `String(id)` writes it (the JavaScript carries
/// the value itself, which a template or a query writes the same). Never
/// `Err`.
fn id_string(v: Option<&Value>) -> Result<Option<String>, Fail> {
    match js::coalesce(v, None) {
        Some(Value::String(s)) => Ok(Some(s.clone())),
        v if js::truthy(v) => Ok(Some(js::to_string(v))),
        _ => Ok(None),
    }
}

/// What ts/slack.ts searchUsers found (UserSearch).
#[derive(Debug, Default, PartialEq, Eq)]
pub struct UserSearch {
    /// "" when nothing matched.
    pub id: String,
    /// The existing IM with them, when the match came from the DM scan.
    pub dm: Option<String>,
    pub workspace_count: usize,
    pub connect_count: usize,
    pub skipped: usize,
    pub capped: bool,
}

/// ts/slack.ts searchUsers: users.list, page by page, then the partners of
/// your IMs that users.list did not have (Slack Connect), one users.info
/// each, up to CONNECT_SCAN_LIMIT.
pub fn search_users(api: &Api, token: &str, name_norm: &str, cookie: Option<&str>) -> Result<UserSearch, Fail> {
    let mut found = UserSearch::default();
    let mut known: HashSet<String> = HashSet::new();
    let mut cursor: Option<String> = None;
    loop {
        let mut params = vec![("limit", "200")];
        if let Some(c) = &cursor {
            params.push(("cursor", c));
        }
        let resp = api.get(token, "users.list", &params, cookie)?;
        for u in elements(js::get(Some(&resp), "members"))?.iter() {
            found.workspace_count += 1;
            if let Some(id) = id_string(prop(u, "u", "id")?)? {
                known.insert(id);
            }
            if member_matches(u, name_norm)? {
                found.id = id_string(prop(u, "u", "id")?)?.unwrap_or_default();
                return Ok(found);
            }
        }
        cursor = next_cursor(&resp);
        if cursor.is_none() {
            break;
        }
    }
    let mut cursor: Option<String> = None;
    loop {
        let mut params = vec![("types", "im"), ("limit", "200")];
        if let Some(c) = &cursor {
            params.push(("cursor", c));
        }
        let resp = api.get(token, "conversations.list", &params, cookie)?;
        for ch in elements(js::get(Some(&resp), "channels"))?.iter() {
            let Some(uid) = id_string(prop(ch, "ch", "user")?)?.filter(|u| !u.is_empty()) else { continue };
            if known.contains(&uid) {
                continue;
            }
            if found.connect_count >= CONNECT_SCAN_LIMIT {
                found.capped = true;
                break;
            }
            known.insert(uid.clone());
            found.connect_count += 1;
            let u = match api.get(token, "users.info", &[("user", uid.as_str())], cookie) {
                Ok(resp) => js::get(Some(&resp), "user").cloned(),
                // A rate limit is let out; any other failure costs this one
                // person, and is counted.
                Err(e @ Fail::RateLimit { .. }) => return Err(e),
                Err(_) => {
                    found.skipped += 1;
                    continue;
                }
            };
            if let Some(u) = u.filter(|u| js::truthy(Some(u))) {
                if member_matches(&u, name_norm)? {
                    found.id = uid;
                    found.dm = Some(js::to_string(Some(js::coalesce(prop(ch, "ch", "id")?, None).unwrap_or(&Value::String(String::new())))));
                    return Ok(found);
                }
            }
        }
        if found.capped {
            break;
        }
        cursor = next_cursor(&resp);
        if cursor.is_none() {
            break;
        }
    }
    found.id = String::new();
    Ok(found)
}

/// ts/slack.ts userNotFoundError: which populations were searched.
pub fn user_not_found_error(r: &str, found: &UserSearch) -> String {
    if found.workspace_count == 0 {
        return format!(
            "Cannot resolve {r}: users.list returned no members at all, so nothing could have matched.\nThat is a token or scope fault, not a wrong handle — this says nothing about whether {r} exists.\n  Check who you are:  slack auth ls"
        );
    }
    let searched = if found.connect_count > 0 {
        format!("{} workspace account(s) and {} Slack Connect DM partner(s)", found.workspace_count, found.connect_count)
    } else {
        format!("{} workspace account(s)", found.workspace_count)
    };
    let mut gaps = Vec::new();
    if found.capped {
        gaps.push(format!("stopped after {CONNECT_SCAN_LIMIT} Slack Connect DM partners, so there may be more"));
    }
    if found.skipped > 0 {
        gaps.push(format!("{} DM partner profile(s) could not be read and were never compared", found.skipped));
    }
    let gap = if gaps.is_empty() { String::new() } else { format!("This search was incomplete: {}.\n", gaps.join("; ")) };
    format!(
        "User not found: {r} — searched {searched}, none matched.\n{gap}Slack Connect people from another workspace are not in users.list, so if they never\nDMed you they cannot be found by name at all. Look them up and use their ID:\n  slack user ls --external"
    )
}

/// auth.test as the self checks read it (no memo): `user_id`, `user`.
fn self_info(api: &Api, token: &str, cookie: Option<&str>) -> Result<Value, Fail> {
    api.get(token, "auth.test", &[], cookie)
}

/// `nameNorm === "you" || nameNorm === "me" || normName(self.user ?? "") === nameNorm`.
fn is_self(info: &Value, name_norm: &str) -> Result<bool, Fail> {
    Ok(name_norm == "you" || name_norm == "me" || same(&norm_value(js::get(Some(info), "user"))?, name_norm)?)
}

/// `self.user_id`, which the TypeScript requires to be truthy.
fn self_id(info: &Value) -> Result<String, Fail> {
    id_string(js::get(Some(info), "user_id"))?.filter(|id| !id.is_empty()).ok_or_else(|| Fail::Error("auth.test did not return user_id".into()))
}

/// ts/slack.ts resolveUserId: `U…`/`W…` (with or without `@`), yourself
/// (`@me`, `@you`, your handle), or a name searchUsers finds.
pub fn resolve_user_id(api: &Api, token: &str, r: &str, cookie: Option<&str>) -> Result<String, Fail> {
    let bare = r.strip_prefix('@').unwrap_or(r);
    if is_user_id(bare) {
        return Ok(bare.to_string());
    }
    if !r.starts_with('@') {
        return Err(Fail::Error(format!("Expected @user or a user ID, got: {r}")));
    }
    let name_norm = norm_name(bare)?;
    let info = self_info(api, token, cookie)?;
    if is_self(&info, &name_norm)? {
        return self_id(&info);
    }
    let found = search_users(api, token, &name_norm, cookie)?;
    if !found.id.is_empty() {
        return Ok(found.id);
    }
    Err(Fail::Error(user_not_found_error(r, &found)))
}

/// ts/slack.ts findExistingDm: the IM with `user_id`, or "", every page.
pub fn find_existing_dm(api: &Api, token: &str, user_id: &str, cookie: Option<&str>) -> Result<String, Fail> {
    let mut cursor: Option<String> = None;
    loop {
        let mut params = vec![("types", "im"), ("limit", "200")];
        if let Some(c) = &cursor {
            params.push(("cursor", c));
        }
        let resp = api.get(token, "conversations.list", &params, cookie)?;
        for ch in elements(js::get(Some(&resp), "channels"))?.iter() {
            if prop(ch, "ch", "user")? == Some(&Value::String(user_id.to_string())) {
                return Ok(js::to_string(Some(js::coalesce(prop(ch, "ch", "id")?, None).unwrap_or(&Value::String(String::new())))));
            }
        }
        cursor = next_cursor(&resp);
        if cursor.is_none() {
            return Ok(String::new());
        }
    }
}

/// ts/slack.ts dmWithUser: the existing DM, or an error naming who.
pub fn dm_with_user(api: &Api, token: &str, user_id: &str, cookie: Option<&str>, label: Option<&str>) -> Result<String, Fail> {
    let dm = find_existing_dm(api, token, user_id, cookie)?;
    if !dm.is_empty() {
        return Ok(dm);
    }
    let who = match label.filter(|l| !l.is_empty()) {
        Some(l) => format!("{l} ({user_id})"),
        None => user_id.to_string(),
    };
    Err(Fail::Error(format!("No existing DM with {who}. Open it once in Slack first.")))
}

/// ts/slack.ts openDm: conversations.open, a write. From here on the
/// command cannot be handed back (`out::commit_write`).
pub fn open_dm(api: &Api, token: &str, user_id: &str, cookie: Option<&str>) -> Result<String, Fail> {
    out::commit_write("conversations.open");
    let resp = api.post(token, "conversations.open", &json!({ "users": user_id }), cookie)?;
    let id = js::get(js::get(Some(&resp), "channel"), "id");
    if !js::truthy(id) {
        return Err(Fail::Error(format!("Failed to open DM with user {user_id}")));
    }
    // `String(id)` wherever the id goes next (a query, a template).
    Ok(js::to_string(id))
}

/// ts/slack.ts resolveChannel: a permalink, a conversation id (with or
/// without `#`), a person (`U…`, `@U…`, `@name`, `@me`) as the DM with
/// them, or `#name` among the channels that are not archived.
pub fn resolve_channel(api: &Api, token: &str, r: &str, cookie: Option<&str>) -> Result<String, Fail> {
    resolve_channel_opts(api, token, r, cookie, false)
}

/// ts/slack.ts resolveChannel(..., { existingDmOnly: true }): never calls
/// conversations.open, even for `@me` / self.
pub fn resolve_channel_existing_dm(api: &Api, token: &str, r: &str, cookie: Option<&str>) -> Result<String, Fail> {
    resolve_channel_opts(api, token, r, cookie, true)
}

fn resolve_channel_opts(api: &Api, token: &str, r: &str, cookie: Option<&str>, existing_dm_only: bool) -> Result<String, Fail> {
    if let Some(url) = parse_slack_permalink(r).filter(|u| !u.channel.is_empty()) {
        return Ok(url.channel);
    }
    if !r.starts_with('@') && !r.starts_with('#') {
        if is_channel_id(r) {
            return Ok(r.to_string());
        }
        if is_user_id(r) {
            return dm_with_user(api, token, r, cookie, None);
        }
        return Err(Fail::Error(format!("Target must start with # or @ (or be a Slack URL/ID), got: {r}")));
    }
    let raw_name = &r[1..];
    if r.starts_with('#') && is_channel_id(raw_name) {
        return Ok(raw_name.to_string());
    }
    let name_norm = norm_name(raw_name)?;
    if r.starts_with('@') {
        if is_user_id(raw_name) {
            return dm_with_user(api, token, raw_name, cookie, None);
        }
        let info = self_info(api, token, cookie)?;
        if is_self(&info, &name_norm)? {
            let user_id = self_id(&info)?;
            if existing_dm_only {
                return dm_with_user(api, token, &user_id, cookie, None);
            }
            let dm = find_existing_dm(api, token, &user_id, cookie)?;
            if !dm.is_empty() {
                return Ok(dm);
            }
            return open_dm(api, token, &user_id, cookie);
        }
        let found = search_users(api, token, &name_norm, cookie)?;
        if found.id.is_empty() {
            return Err(Fail::Error(user_not_found_error(r, &found)));
        }
        if let Some(dm) = found.dm.filter(|d| !d.is_empty()) {
            return Ok(dm);
        }
        return dm_with_user(api, token, &found.id, cookie, Some(r));
    }
    let lc_name = lower(raw_name)?;
    let mut cursor: Option<String> = None;
    loop {
        let mut params = vec![("limit", "200"), ("types", "public_channel,private_channel"), ("exclude_archived", "true")];
        if let Some(c) = &cursor {
            params.push(("cursor", c));
        }
        let resp = api.get(token, "conversations.list", &params, cookie)?;
        for ch in elements(js::get(Some(&resp), "channels"))?.iter() {
            let name = js::to_string(Some(js::coalesce(prop(ch, "ch", "name")?, None).unwrap_or(&Value::String(String::new()))));
            if same(&lower_name(&name)?, &lc_name)? {
                return Ok(js::to_string(Some(js::coalesce(prop(ch, "ch", "id")?, None).unwrap_or(&Value::String(String::new())))));
            }
        }
        cursor = next_cursor(&resp);
        if cursor.is_none() {
            break;
        }
    }
    Err(Fail::Error(format!("channel not found: {r}")))
}

/// ts/todo.ts resolveChannelCached: `#name` through cache.json (an hour,
/// per workspace), with withRateLimitRetry around the lookup; anything else
/// straight to resolve_channel.
pub fn resolve_channel_cached(api: &Api, lookups: &mut Lookups, token: &str, r: &str, cookie: Option<&str>) -> Result<String, Fail> {
    if !r.starts_with('#') {
        return resolve_channel(api, token, r, cookie);
    }
    let scope = lookups.cache_scope(api, token, cookie);
    if let Some(hit) = lookups.cache.get(Kind::Channels, &scope, r).filter(|h| !h.is_empty()) {
        return Ok(hit);
    }
    let id = api.retry("resolveChannel", || resolve_channel(api, token, r, cookie))?;
    lookups.cache.set(Kind::Channels, &scope, r, Value::String(id.clone()));
    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_and_names() {
        assert!(is_channel_id("C00000001") && is_channel_id("D12345678") && !is_channel_id("C0000001") && !is_channel_id("c00000001") && !is_channel_id("C0000000a"));
        assert!(is_user_id("U0000001") && is_user_id("W1234567") && is_user_id("U000001") && !is_user_id("U00001") && !is_user_id("u0000001"));
        assert_eq!(norm_name("Deploy-Bot_ x\u{3000}\u{feff}Y").ok(), Some("deploybotxy".into()));
        assert_eq!(norm_name("ΟΔΟΣ Σ").ok(), Some("οδοςσ".into()));
        let greek = norm_value(Some(&Value::String("ΣΤΑΘΗΣ Π.".into()))).ok().unwrap();
        assert_eq!(same(&greek, "alice").ok(), Some(false));
        assert_eq!(same(&greek, "σταθηςπ.").ok(), Some(true));
        assert_eq!(norm_value(Some(&Value::from(5))).err().map(|e| e.message()), Some("s.toLowerCase is not a function. (In 's.toLowerCase()', 's.toLowerCase' is undefined)".into()));
        assert_eq!(prop(&Value::Null, "ch", "name").err().map(|e| e.message()), Some("null is not an object (evaluating 'ch.name')".into()));
        assert_eq!(elements(Some(&Value::from("a😀"))).ok().unwrap().len(), 2);
        assert_eq!(elements(Some(&serde_json::json!({}))).err().map(|e| e.message()), Some("{} is not iterable".into()));
    }

    #[test]
    fn not_found_texts() {
        let none = UserSearch::default();
        assert!(user_not_found_error("@x", &none).starts_with("Cannot resolve @x: users.list returned no members at all"));
        let some = UserSearch { workspace_count: 3, connect_count: 2, skipped: 1, capped: true, ..Default::default() };
        assert_eq!(
            user_not_found_error("@x", &some),
            "User not found: @x — searched 3 workspace account(s) and 2 Slack Connect DM partner(s), none matched.\nThis search was incomplete: stopped after 200 Slack Connect DM partners, so there may be more; 1 DM partner profile(s) could not be read and were never compared.\nSlack Connect people from another workspace are not in users.list, so if they never\nDMed you they cannot be found by name at all. Look them up and use their ID:\n  slack user ls --external"
        );
    }
}
