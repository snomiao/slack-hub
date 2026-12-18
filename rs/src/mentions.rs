//! ts/format.ts's mention encoding: `@handle` / `@名前` tokens in a message
//! become `<@U…>` (encodeMentionsDetailed, mentionWarnings), and names written
//! without a tag are linted (findUntaggedMentions). The token regexes use
//! Unicode scripts, so they run on an ECMAScript engine (rs/src/jsre.rs).
//!
//! Directory lookups are fail-soft as there: a failed users.list or channel
//! member read leaves the tokens "unavailable", never fails the send. The
//! `HandBack` in the signatures is never returned (names are lower-cased
//! from the table, js::to_lower).

use crate::api::{Api, Fail};
use crate::config::HandBack;
use crate::guards::to_lower;
use crate::js;
use crate::jsre::{utf16, Re};
use serde_json::{Map, Value};

const NAME_CHARS: &str = "\\p{Script=Han}\\p{Script=Hiragana}\\p{Script=Katakana}A-Za-z0-9";

const HONORIFIC_SUFFIXES: [&str; 16] = ["さん", "さま", "様", "君", "くん", "ちゃん", "氏", "先生", "先輩", "殿", "老师", "老師", "兄", "姐", "哥", "姐妹"];

/// One mention that resolves: `surface` (as written, without an honorific
/// left outside the tag) → `user_id`.
#[derive(Clone, Debug, PartialEq)]
pub struct Resolved {
    pub surface: String,
    pub display: String,
    pub user_id: String,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Reason {
    NoMatch,
    Ambiguous,
    Unavailable,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Unresolved {
    pub surface: String,
    pub reason: Reason,
}

/// MentionEncodeResult.
#[derive(Clone, Debug, PartialEq)]
pub struct Encoded {
    pub text: String,
    pub resolved: Vec<Resolved>,
    pub unresolved: Vec<Unresolved>,
}

fn token_re() -> Re {
    let run = format!("[{NAME_CHARS}ー]+");
    let token = format!("{run}(?:[._-]+{run})*");
    Re::new(&format!("(?<![A-Za-z0-9._@<-])@({token})"), "gu").expect("the TypeScript's own pattern")
}

thread_local! {
    static CJK: Re = Re::new("[\\p{Script=Han}\\p{Script=Hiragana}\\p{Script=Katakana}]", "u").expect("the TypeScript's own pattern");
}

/// isCjk: holds a Han, Hiragana or Katakana character.
pub fn is_cjk(s: &str) -> bool {
    CJK.with(|re| re.test(s))
}

/// normHandle: lower case, without `-`, `_` and whitespace.
fn norm_handle(s: &str) -> Result<String, HandBack> {
    Ok(to_lower(s)?.chars().filter(|&c| c != '-' && c != '_' && !js::is_space(c)).collect())
}

fn len16(s: &str) -> usize {
    js::utf16_len(s)
}

/// `s.slice(0, n)` in code units (n on a character boundary here).
fn head16(s: &str, n: usize) -> String {
    String::from_utf16_lossy(&utf16(s)[..n.min(len16(s))])
}

fn tail16(s: &str, n: usize) -> String {
    let u = utf16(s);
    String::from_utf16_lossy(&u[n.min(u.len())..])
}

fn str_field<'a>(u: &'a Map<String, Value>, k: &str) -> Option<&'a str> {
    u.get(k).and_then(Value::as_str)
}

fn profile(u: &Map<String, Value>) -> Map<String, Value> {
    u.get("profile").and_then(Value::as_object).cloned().unwrap_or_default()
}

/// userMatchesHandle: name, real_name, display_name or the profile's
/// real_name equal to the handle (loosely), or the email exactly.
fn user_matches_handle(u: &Map<String, Value>, handle: &str) -> Result<bool, HandBack> {
    let nh = norm_handle(handle)?;
    let p = profile(u);
    for v in [str_field(u, "name"), str_field(u, "real_name"), str_field(&p, "display_name"), str_field(&p, "real_name")].into_iter().flatten() {
        if !v.is_empty() && norm_handle(v)? == nh {
            return Ok(true);
        }
    }
    let email = match str_field(&p, "email") {
        Some(e) => to_lower(e)?,
        None => String::new(),
    };
    Ok(!email.is_empty() && email == to_lower(handle)?)
}

/// fullNameForms: the whole display_name / real_name / name, normalised,
/// 2 code units or more, each once.
fn full_name_forms(u: &Map<String, Value>) -> Result<Vec<String>, HandBack> {
    let p = profile(u);
    let mut forms: Vec<String> = Vec::new();
    for v in [str_field(&p, "display_name"), str_field(u, "real_name"), str_field(u, "name"), str_field(&p, "real_name")].into_iter().flatten() {
        if v.is_empty() {
            continue;
        }
        let n = norm_handle(v)?;
        if len16(&n) >= 2 && !forms.contains(&n) {
            forms.push(n);
        }
    }
    Ok(forms)
}

/// displayNameOf: display_name, real_name or name, the first not empty;
/// else `String(id ?? "?")`.
pub fn display_name_of(u: &Map<String, Value>) -> String {
    let p = profile(u);
    let first = [str_field(&p, "display_name"), str_field(u, "real_name"), str_field(u, "name")].into_iter().flatten().find(|s| !s.is_empty()).map(str::to_string);
    first.unwrap_or_else(|| js::to_string(js::coalesce(u.get("id"), Some(&Value::from("?")))))
}

enum Cjk {
    Match { user_id: String, match_len: usize, display: String },
    Ambiguous,
}

/// matchCjkRun: a directory member whose full name is the token, or the
/// token less one trailing honorific; the longest name wins, a tie between
/// two people is ambiguous.
fn match_cjk_run(run: &str, dir: &[Map<String, Value>]) -> Result<Option<Cjk>, HandBack> {
    let nr = norm_handle(run)?;
    let mut best: Option<(String, usize, usize, String)> = None;
    let mut ambiguous = false;
    for u in dir {
        let id = str_field(u, "id").unwrap_or("");
        if id.is_empty() {
            continue;
        }
        for form in full_name_forms(u)? {
            let mut raw_len = None;
            if nr == form {
                raw_len = Some(len16(run));
            } else {
                for h in HONORIFIC_SUFFIXES {
                    if len16(run) > len16(h) && run.ends_with(h) && norm_handle(&run[..run.len() - h.len()])? == form {
                        raw_len = Some(len16(run) - len16(h));
                        break;
                    }
                }
            }
            let Some(raw_len) = raw_len else { continue };
            let flen = len16(&form);
            match &best {
                Some((bid, _, blen, _)) if flen == *blen && bid != id => ambiguous = true,
                Some((_, _, blen, _)) if flen <= *blen => {}
                _ => {
                    best = Some((id.to_string(), raw_len, flen, display_name_of(u)));
                    ambiguous = false;
                }
            }
        }
    }
    Ok(best.map(|(user_id, match_len, _, display)| if ambiguous { Cjk::Ambiguous } else { Cjk::Match { user_id, match_len, display } }))
}

/// A paged list read the way ts/slack.ts reads it: `field` of each page, the
/// next page by `response_metadata.next_cursor`. `Err` for a failed request
/// or a page the JavaScript would throw on.
fn paged(api: &Api, token: &str, method: &str, params: &[(&str, &str)], field: &str, cookie: Option<&str>) -> Result<Vec<Value>, Fail> {
    let mut all = Vec::new();
    let mut cursor = String::new();
    loop {
        let mut p: Vec<(&str, &str)> = params.to_vec();
        if !cursor.is_empty() {
            p.push(("cursor", cursor.as_str()));
        }
        let resp = api.get(token, method, &p, cookie)?;
        match js::coalesce(resp.get(field), None) {
            None => {}
            Some(Value::Array(a)) => all.extend(a.iter().cloned()),
            // push(...string) spreads its characters.
            Some(Value::String(s)) => all.extend(s.chars().map(|c| Value::String(c.to_string()))),
            // Anything else is not iterable: a TypeError.
            Some(_) => return Err(Fail::Error("not iterable".into())),
        }
        let next = js::coalesce(js::get(js::get(Some(&resp), "response_metadata"), "next_cursor"), None);
        cursor = match next {
            None => String::new(),
            Some(v) => js::to_string(Some(v)),
        };
        if !js::truthy(next) {
            break;
        }
    }
    Ok(all)
}

/// ts/slack.ts listUsers: every page of users.list.
pub fn list_users(api: &Api, token: &str, cookie: Option<&str>) -> Result<Vec<Value>, Fail> {
    paged(api, token, "users.list", &[("limit", "200")], "members", cookie)
}

/// ts/slack.ts listConversationMembers.
fn list_conversation_members(api: &Api, token: &str, channel: &str, cookie: Option<&str>) -> Result<Vec<Value>, Fail> {
    paged(api, token, "conversations.members", &[("channel", channel), ("limit", "200")], "members", cookie)
}

fn records(v: &[Value]) -> Vec<Map<String, Value>> {
    v.iter().map(|x| x.as_object().cloned().unwrap_or_default()).collect()
}

enum State {
    Pending,
    Ambiguous,
    Resolved { user_id: String, match_len: usize, display: String },
}

/// encodeMentionsDetailed(token, text, channelId): each `@token` resolved
/// against users.list, then (for those still open) the channel's members.
pub fn encode_mentions_detailed(api: &Api, token: &str, text: &str, channel_id: Option<&str>, cookie: Option<&str>) -> Result<Encoded, HandBack> {
    let re = token_re();
    let u = utf16(text);
    let mut tokens: Vec<String> = Vec::new();
    for m in re.all(&u) {
        let t = m.text(&u, 1).unwrap_or_default();
        if !tokens.contains(&t) {
            tokens.push(t);
        }
    }
    if tokens.is_empty() {
        return Ok(Encoded { text: text.to_string(), resolved: Vec::new(), unresolved: Vec::new() });
    }
    let mut res: Vec<State> = tokens.iter().map(|_| State::Pending).collect();
    let resolve_against = |res: &mut Vec<State>, dir: &[Map<String, Value>]| -> Result<(), HandBack> {
        for (i, t) in tokens.iter().enumerate() {
            if !matches!(res[i], State::Pending) {
                continue;
            }
            if is_cjk(t) {
                match match_cjk_run(t, dir)? {
                    Some(Cjk::Ambiguous) => res[i] = State::Ambiguous,
                    Some(Cjk::Match { user_id, match_len, display }) => res[i] = State::Resolved { user_id, match_len, display },
                    None => {}
                }
            } else {
                let mut hits = Vec::new();
                for u in dir {
                    if user_matches_handle(u, t)? {
                        hits.push(u);
                    }
                }
                let mut ids: Vec<&str> = Vec::new();
                for h in &hits {
                    if let Some(id) = str_field(h, "id").filter(|s| !s.is_empty()) {
                        if !ids.contains(&id) {
                            ids.push(id);
                        }
                    }
                }
                if ids.len() == 1 {
                    let hit = hits.iter().find(|h| str_field(h, "id").is_some()).expect("a hit with an id");
                    res[i] = State::Resolved { user_id: str_field(hit, "id").unwrap_or("").to_string(), match_len: len16(t), display: display_name_of(hit) };
                } else if ids.len() > 1 {
                    res[i] = State::Ambiguous;
                }
            }
        }
        Ok(())
    };

    let ws_ok = match list_users(api, token, cookie) {
        Ok(members) => {
            resolve_against(&mut res, &records(&members))?;
            true
        }
        Err(_) => false,
    };

    let still_pending = res.iter().any(|s| matches!(s, State::Pending));
    let channel_id = channel_id.filter(|c| !c.is_empty());
    let mut channel_attempted = false;
    let mut channel_ok = true;
    if let (true, Some(ch)) = (still_pending, channel_id) {
        channel_attempted = true;
        let infos = (|| -> Result<Vec<Map<String, Value>>, Fail> {
            let mut infos = Vec::new();
            for member in list_conversation_members(api, token, ch, cookie)? {
                let uid = js::to_string(Some(&member));
                let info = api.get(token, "users.info", &[("user", &uid)], cookie)?;
                let mut user = info.get("user").and_then(Value::as_object).cloned().unwrap_or_default();
                if !user.get("id").is_some_and(Value::is_string) {
                    user.insert("id".into(), member);
                }
                infos.push(user);
            }
            Ok(infos)
        })();
        match infos {
            Ok(infos) => resolve_against(&mut res, &infos)?,
            Err(_) => channel_ok = false,
        }
    }
    let searched_fully = ws_ok && (channel_id.is_none() || (channel_attempted && channel_ok));

    let mut resolved = Vec::new();
    let mut unresolved = Vec::new();
    for (t, r) in tokens.iter().zip(&res) {
        match r {
            State::Resolved { user_id, match_len, display } => resolved.push(Resolved { surface: format!("@{}", head16(t, *match_len)), display: display.clone(), user_id: user_id.clone() }),
            State::Ambiguous => unresolved.push(Unresolved { surface: format!("@{t}"), reason: Reason::Ambiguous }),
            State::Pending => unresolved.push(Unresolved { surface: format!("@{t}"), reason: if searched_fully { Reason::NoMatch } else { Reason::Unavailable } }),
        }
    }
    let out = re.replace_all(text, |m, s| {
        let full = m.text(s, 0).unwrap_or_default();
        let tk = m.text(s, 1).unwrap_or_default();
        match tokens.iter().position(|t| *t == tk).map(|i| &res[i]) {
            Some(State::Resolved { user_id, match_len, .. }) => format!("<@{user_id}>{}", tail16(&tk, *match_len)),
            _ => full,
        }
    });
    Ok(Encoded { text: out, resolved, unresolved })
}

/// mentionWarnings: a line for each mention that will not notify (the
/// "unavailable" one once).
pub fn mention_warnings(unresolved: &[Unresolved]) -> Vec<String> {
    let mut lines = Vec::new();
    let mut said_unavailable = false;
    for u in unresolved {
        match u.reason {
            Reason::Ambiguous => lines.push(format!("{} matches multiple people — not tagged, sent as plain text (use <@USERID> to tag)", u.surface)),
            Reason::Unavailable => {
                if said_unavailable {
                    continue;
                }
                lines.push("could not fetch the user list (users:read missing or an API/connection error) — @mentions not tagged, sent as plain text".into());
                said_unavailable = true;
            }
            Reason::NoMatch => lines.push(format!("{} matched no one — not tagged, sent as plain text", u.surface)),
        }
    }
    lines
}

/// A plain-text name that resolves to a member with no tag in the message.
#[derive(Clone, Debug, PartialEq)]
pub struct Untagged {
    pub surface: String,
    pub display: String,
    pub user_id: String,
}

/// extractPersonRefs: (name, honorific) pairs — CJK names before an
/// honorific, then `Dear/Hi/Hello/Hey <Name>`, then a `<Name>,` salutation.
fn extract_person_refs(text: &str) -> Vec<(String, String)> {
    let u = utf16(text);
    let mut refs = Vec::new();
    let hon = Re::new(&format!("([{NAME_CHARS}]{{1,12}})({})", HONORIFIC_SUFFIXES.join("|")), "gu").expect("the TypeScript's own pattern");
    for m in hon.all(&u) {
        refs.push((m.text(&u, 1).unwrap_or_default(), m.text(&u, 2).unwrap_or_default()));
    }
    let greet = Re::new("\\b(?:dear|hi|hello|hey)\\b[ \\t]+([A-Z][A-Za-z'’-]{1,20})", "gi").expect("the TypeScript's own pattern");
    for m in greet.all(&u) {
        refs.push((m.text(&u, 1).unwrap_or_default(), String::new()));
    }
    let salute = Re::new("(?:^|\\n)[ \\t]*([A-Z][A-Za-z'’-]{1,20}),", "g").expect("the TypeScript's own pattern");
    for m in salute.all(&u) {
        refs.push((m.text(&u, 1).unwrap_or_default(), String::new()));
    }
    refs
}

/// nameFormsOf: name, real_name, display_name and the profile's real_name,
/// whole and split at whitespace, normalised, 2 code units or more.
fn name_forms_of(u: &Map<String, Value>) -> Result<Vec<String>, HandBack> {
    let p = profile(u);
    let mut forms: Vec<String> = Vec::new();
    for v in [str_field(u, "name"), str_field(u, "real_name"), str_field(&p, "display_name"), str_field(&p, "real_name")].into_iter().flatten() {
        if v.is_empty() {
            continue;
        }
        let pieces = std::iter::once(v).chain(split_ws(v));
        for piece in pieces {
            let n = norm_handle(piece)?;
            if len16(&n) >= 2 && !forms.contains(&n) {
                forms.push(n);
            }
        }
    }
    Ok(forms)
}

/// `v.split(/\s+/)`.
fn split_ws(v: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut in_ws = false;
    for (i, c) in v.char_indices() {
        if js::is_space(c) {
            if !in_ws {
                out.push(&v[start..i]);
                in_ws = true;
            }
        } else if in_ws {
            start = i;
            in_ws = false;
        }
    }
    out.push(if in_ws { "" } else { &v[start..] });
    out
}

/// matchMemberForm: the member form a reference matches: exactly, or for a
/// CJK reference, one containing the other.
fn match_member_form(r: &str, forms: &[String]) -> Result<Option<String>, HandBack> {
    let nr = norm_handle(r)?;
    if len16(&nr) < 2 {
        return Ok(None);
    }
    if let Some(f) = forms.iter().find(|f| **f == nr) {
        return Ok(Some(f.clone()));
    }
    if is_cjk(r) {
        if let Some(f) = forms.iter().find(|f| nr.contains(f.as_str()) || f.contains(nr.as_str())) {
            return Ok(Some(f.clone()));
        }
    }
    Ok(None)
}

/// findUntaggedMentions: person-references in the text that are a member
/// with no `<@U…>` in it. No users.list read when there is no reference.
/// `Ok(None)`: users.list could not be read (the caller drops the lint then).
pub fn find_untagged_mentions(api: &Api, token: &str, text: &str, cookie: Option<&str>) -> Result<Option<Vec<Untagged>>, HandBack> {
    let refs = extract_person_refs(text);
    if refs.is_empty() {
        return Ok(Some(Vec::new()));
    }
    let tag = Re::new("<@([A-Z0-9]+)(?:\\|[^>]*)?>", "g").expect("the TypeScript's own pattern");
    let u = utf16(text);
    let tagged: Vec<String> = tag.all(&u).iter().filter_map(|m| m.text(&u, 1)).collect();
    let Ok(members) = list_users(api, token, cookie) else { return Ok(None) };
    let mut pool = Vec::new();
    for m in records(&members) {
        if m.get("deleted") == Some(&Value::Bool(true)) || m.get("is_bot") == Some(&Value::Bool(true)) || m.get("id") == Some(&Value::from("USLACKBOT")) {
            continue;
        }
        let id = str_field(&m, "id").unwrap_or("").to_string();
        if id.is_empty() {
            continue;
        }
        pool.push((id, name_forms_of(&m)?, display_name_of(&m)));
    }
    let mut out = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for (r, honorific) in refs {
        for (id, forms, display) in &pool {
            let Some(form) = match_member_form(&r, forms)? else { continue };
            if tagged.contains(id) || seen.contains(id) {
                break;
            }
            seen.push(id.clone());
            let surface = if is_cjk(&r) { format!("{form}{honorific}") } else { r.clone() };
            out.push(Untagged { surface, display: display.clone(), user_id: id.clone() });
            break;
        }
    }
    Ok(Some(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refs_and_forms() {
        assert_eq!(
            extract_person_refs("山田さん、hi bob\nAlice, see 鈴木先生"),
            vec![("山田".into(), "さん".into()), ("鈴木".into(), "先生".into()), ("bob".into(), String::new()), ("Alice".into(), String::new())]
        );
        assert_eq!(split_ws(" a  b "), vec!["", "a", "b", ""]);
        assert!(is_cjk("x山") && !is_cjk("abc"));
        let u = serde_json::json!({ "id": "U1", "name": "taro.yamada", "real_name": "Taro Yamada", "profile": { "display_name": "山田 太郎" } });
        let u = u.as_object().unwrap();
        assert_eq!(name_forms_of(u).unwrap(), vec!["taro.yamada", "taroyamada", "taro", "yamada", "山田太郎", "山田", "太郎"]);
        assert_eq!(full_name_forms(u).unwrap(), vec!["山田太郎", "taroyamada", "taro.yamada"]);
        assert_eq!(mention_warnings(&[Unresolved { surface: "@x".into(), reason: Reason::Unavailable }, Unresolved { surface: "@y".into(), reason: Reason::Unavailable }]).len(), 1);
    }

    #[test]
    fn tokens() {
        let re = token_re();
        let s = utf16("hi @alice. mail a@b.c <@U1> @@x @田中Taro @佐藤.dev @鈴木陽菜さん");
        let toks: Vec<String> = re.all(&s).iter().filter_map(|m| m.text(&s, 1)).collect();
        assert_eq!(toks, vec!["alice", "田中Taro", "佐藤.dev", "鈴木陽菜さん"]);
        let dir = vec![serde_json::json!({ "id": "U2", "name": "hina", "profile": { "display_name": "鈴木陽菜" } }).as_object().unwrap().clone()];
        match match_cjk_run("鈴木陽菜さん", &dir).unwrap() {
            Some(Cjk::Match { user_id, match_len, .. }) => assert_eq!((user_id.as_str(), match_len), ("U2", 4)),
            _ => panic!("no match"),
        }
    }
}
