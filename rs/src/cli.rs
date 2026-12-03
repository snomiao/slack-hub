//! What every native command shares: the option values it answers (from the
//! argv yargs.rs reads), the error exit of a yargs command handler, and the
//! steps of reading messages from search.messages.

use crate::api::{Api, Fail};
use crate::config::HandBack;
use crate::msgfmt::{self, Fmt};
use crate::yargs::Argv;
use crate::{js, newlines, out};
use serde_json::Value;

/// A count option as the native commands answer it: a whole number up to
/// 999,999,999 (`--count 10`, `-n10`, `--count=1e3`). Anything else yargs
/// lets through (NaN, a fraction, a negative number, an array when the option
/// is repeated) goes to the JavaScript.
pub fn count(argv: &Argv, key: &str) -> Option<usize> {
    argv.get(key)?.as_u64().filter(|n| *n <= 999_999_999).map(|n| n as usize)
}

/// `--workspace`/`-w`: `Some(None)` when not given; `None` (hand back) for an
/// empty name, one that starts with `-`, or the option given twice.
pub fn workspace(argv: &Argv) -> Option<Option<String>> {
    match argv.get("workspace") {
        None => Some(None),
        Some(Value::String(w)) if !w.is_empty() && !w.starts_with('-') => Some(Some(w.clone())),
        Some(_) => None,
    }
}

/// A boolean option (always set: they all have a default here).
pub fn boolean(argv: &Argv, key: &str) -> Option<bool> {
    argv.get(key)?.as_bool()
}

pub fn hand_back_on<T>(r: Result<T, HandBack>) -> T {
    r.unwrap_or_else(|HandBack| out::hand_back())
}

/// The error a yargs command handler threw: its message, exit 1.
pub fn fail(message: &str) -> ! {
    out::err(message);
    out::exit(1)
}

/// ts/slack.ts searchPage, with the newline repair at the fetch.
pub fn search_page(api: &Api, token: &str, query: &str, page: usize, cookie: Option<&str>) -> Result<Value, Fail> {
    let page = page.to_string();
    let params = [("query", query), ("sort", "timestamp"), ("sort_dir", "desc"), ("count", "100"), ("page", page.as_str())];
    let mut resp = api.get(token, "search.messages", &params, cookie)?;
    newlines::repair_messages(&mut resp).map_err(|HandBack| Fail::HandBack)?;
    Ok(resp)
}

/// An id the TypeScript would put into a RegExp it cannot build makes it fail
/// there: answered by the JavaScript, before anything is printed here.
pub fn check_mentions(matches: &[Value]) {
    for m in matches {
        let raw = js::get(Some(m), "text").and_then(Value::as_str).map(str::to_string);
        let texts = raw.into_iter().chain(msgfmt::parse_attachments(m).into_iter().map(|a| a.text));
        if texts.flat_map(|t| msgfmt::mention_ids(&t)).any(|id| !msgfmt::regex_safe(&id)) {
            out::hand_back();
        }
    }
}

/// Where a search match was said, as cmdSearch and cmdNews label it: `#chan`,
/// or `@handle` for a DM (looked up when the DM's name is a user id).
pub fn channel_label(fmt: &mut Fmt, token: &str, m: &Value, cookie: Option<&str>) -> String {
    let ch = js::get(Some(m), "channel");
    let is_im = js::get(ch, "is_im") == Some(&Value::Bool(true));
    let raw_name = js::get(ch, "name").and_then(Value::as_str).unwrap_or("dm");
    if is_im && raw_name.starts_with('U') {
        let key = format!("@{raw_name}");
        if !fmt.mem.contains_key(&key) {
            let h = fmt.user_handle(token, raw_name, cookie);
            fmt.mem.insert(key.clone(), h);
        }
        format!("@{}", js::to_string(js::coalesce(fmt.mem.get(&key), Some(&Value::String(raw_name.to_string())))))
    } else if is_im {
        format!("@{raw_name}")
    } else {
        format!("#{raw_name}")
    }
}
