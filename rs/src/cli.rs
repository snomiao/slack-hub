//! What every native command shares: the option values it answers (from the
//! argv yargs.rs reads), the error exit of a yargs command handler, and the
//! steps of reading messages from search.messages.

use crate::api::{Api, Fail};
use crate::config::HandBack;
use crate::msgfmt::{self, Fmt};
use crate::middleware::Ready;
use crate::yargs::Argv;
use crate::{js, newlines, out, tz};
use serde_json::Value;

/// A count option as the handler gets it: `Number(argv[key])`, whatever
/// yargs made of it (a fraction, a negative number, NaN or ±Infinity, which
/// yargs.rs may hold as their `String()`, or NaN for the array of an option
/// given twice). Always `Some`.
pub fn count(argv: &Argv, key: &str) -> Option<f64> {
    number(argv, key)
}

/// A number option as the TypeScript's handler gets it, for a value it
/// compares or does arithmetic with: `Number(argv[key])`, NaN for the array
/// of an option given twice (`Number([1, 2])`). A handler that writes the
/// value itself (`String(limit)`, "1,2" for that array) reads it with
/// [`num`]. Always `Some`.
pub fn number(argv: &Argv, key: &str) -> Option<f64> {
    Some(js::to_number(Some(&num(argv, key))))
}

/// `argv[key]` read as JavaScript reads a flag: its truthiness (`--json`,
/// `--json --json`, `--no-json`).
pub fn flag(argv: &Argv, key: &str) -> bool {
    js::truthy(argv.get(key))
}

/// An optional string option or positional: `None` inside when it is
/// undefined; another value (the array of an option given twice, a number)
/// as `String()` writes it, "a,b", the way a handler that puts it into a
/// template or a query sees it. Always `Some`.
pub fn opt_str(argv: &Argv, key: &str) -> Option<Option<String>> {
    match argv.get(key) {
        None | Some(Value::Null) => Some(None),
        Some(Value::String(s)) => Some(Some(s.clone())),
        Some(v) => Some(Some(js::to_string(Some(v)))),
    }
}

/// `--workspace`/`-w`, as `if (argv.workspace)` reads it: `Some(None)` when
/// not given or empty; given twice, the array's `String()` ("a,b"). Always
/// `Some`.
pub fn workspace(argv: &Argv) -> Option<Option<String>> {
    match argv.get("workspace") {
        None | Some(Value::Null) => Some(None),
        Some(Value::String(w)) if w.is_empty() => Some(None),
        Some(Value::String(w)) => Some(Some(w.clone())),
        Some(v) => Some(Some(js::to_string(Some(v))).filter(|w| !w.is_empty())),
    }
}

/// A boolean option as `if (argv[key])` reads it: its truthiness (an array
/// when it is given twice is truthy). Always `Some`.
pub fn boolean(argv: &Argv, key: &str) -> Option<bool> {
    Some(flag(argv, key))
}

/// A number option as the handler gets it, raw: what yargs gives (any
/// number; the array of an option given twice; NaN or ±Infinity, which
/// yargs.rs may hold as their `String()`), `null` when absent. The
/// TypeScript only ever writes it (`String(limit)`, [`js::to_string`]) or
/// compares and slices with it (`Number(limit)`, [`js::to_number`]).
pub fn num(argv: &Argv, key: &str) -> Value {
    argv.get(key).cloned().unwrap_or(Value::Null)
}

/// `list.slice(0, end)`'s end: ToIntegerOrInfinity of `end` (NaN is 0),
/// counted from the back when negative.
pub fn slice_end(len: usize, end: f64) -> usize {
    let e = if end.is_nan() { 0.0 } else { end.trunc() };
    if e < 0.0 {
        (len as f64 + e).max(0.0) as usize
    } else {
        e.min(len as f64) as usize
    }
}

/// `list.slice(0, end)` in place.
pub fn slice_to(list: &mut Vec<Value>, end: f64) {
    let n = slice_end(list.len(), end);
    list.truncate(n);
}

/// The TypeError JavaScriptCore throws calling a method a value does not
/// have, e.g. `filter.toLowerCase()` on the array yargs makes of an option
/// given twice: `<callee> is not a function. (In '<call>', '<callee>' is
/// undefined)`.
pub fn not_a_function(callee: &str, call: &str) -> Fail {
    Fail::Error(format!("{callee} is not a function. (In '{call}', '{callee}' is undefined)"))
}

/// `r` for a check of the local clock (the time slice's `tz::check_local_clock`),
/// which reads the zone bun would use: handed back while that check can fail.
pub fn hand_back_on<T>(r: Result<T, HandBack>) -> T {
    r.unwrap_or_else(|HandBack| out::hand_back())
}

/// `new Date(ms)`'s local getters: [`tz::local_time`], or where that does not
/// vouch for the moment (before 1970, after 2099), the same reading from the
/// tz database in the process's zone (TZ, else the system's).
pub fn local_time(ms: f64) -> Option<tz::LocalTime> {
    if let Ok(t) = tz::local_time(ms) {
        return t;
    }
    if !ms.is_finite() || ms.abs() > 8.64e15 {
        return None;
    }
    let zone = std::env::var("TZ").ok().and_then(|n| jiff::tz::TimeZone::get(n.trim_start_matches(':')).ok()).unwrap_or_else(jiff::tz::TimeZone::system);
    let at = jiff::Timestamp::from_millisecond(ms.trunc() as i64).ok()?;
    let d = zone.to_datetime(at);
    Some(tz::LocalTime {
        year: i32::from(d.year()),
        month0: d.month() as u32 - 1,
        day: d.day() as u32,
        weekday: d.weekday().to_sunday_zero_offset() as u32,
        hour: d.hour() as u32,
        minute: d.minute() as u32,
        second: d.second() as u32,
    })
}

/// The error a yargs command handler threw: its message, exit 1.
pub fn fail(message: &str) -> ! {
    out::err(message);
    out::exit(1)
}

/// How a handler ends on an error: its message, exit 1. A `Fail::HandBack`
/// only comes from a helper of another module (rs/src/api.rs, resolve.rs,
/// newlines.rs) and is passed on as it is.
pub fn fail_with(e: Fail) -> ! {
    match e {
        Fail::HandBack => out::hand_back(),
        e => fail(&e.message()),
    }
}

/// main()'s token for the handler (`tok(argv)`) and the API client.
pub fn start(ready: &Ready) -> (Api<'_>, &str) {
    ready.tok();
    // The middleware has ended the command already where there is no token.
    let token = ready.token.as_deref().unwrap_or_default();
    match Api::new(&ready.cfg) {
        Ok(api) => (api, token),
        Err(e) => fail_with(e),
    }
}

/// What a native read does with main()'s context (`ready`: the token, the
/// cookie, the config with any `@who` applied): `answer` works out every
/// line, which is printed only once it is all there. An error is the
/// handler's (message, exit 1).
pub fn serve(ready: &Ready, answer: impl FnOnce(&Api, &str, Option<&str>) -> Result<Vec<String>, Fail>) -> ! {
    let (api, token) = start(ready);
    match answer(&api, token, ready.cookie.as_deref()) {
        Ok(lines) => {
            for line in &lines {
                out::out(line);
            }
            out::exit(0)
        }
        Err(e) => fail_with(e),
    }
}

/// `serve` for a command that prints as it goes, to both streams, and may
/// fail after printing some: `answer` prints with `out::out_held` and
/// `out::err`, which hold every line, in order, until the command answers
/// (or a rate-limit wait shows them, as the TypeScript would have by then).
/// An error comes after the lines so far (exit 1).
pub fn serve_as_it_goes(ready: &Ready, answer: impl FnOnce(&Api, &str, Option<&str>) -> Result<(), Fail>) -> ! {
    let (api, token) = start(ready);
    match answer(&api, token, ready.cookie.as_deref()) {
        Ok(()) => out::exit(0),
        Err(e) => fail_with(e),
    }
}

/// ts/slack.ts searchPage, with the newline repair at the fetch.
pub fn search_page(api: &Api, token: &str, query: &str, page: usize, cookie: Option<&str>) -> Result<Value, Fail> {
    let page = page.to_string();
    let params = [("query", query), ("sort", "timestamp"), ("sort_dir", "desc"), ("count", "100"), ("page", page.as_str())];
    let mut resp = api.get(token, "search.messages", &params, cookie)?;
    newlines::repair_messages(&mut resp)?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn options_as_javascript_coerces_them() {
        let argv = Argv(json!({ "n": [1, 2], "x": "NaN", "s": ["a", "b"], "b": [true, false], "k": 1.5 }).as_object().unwrap().clone());
        assert!(number(&argv, "n").unwrap().is_nan());
        assert!(count(&argv, "x").unwrap().is_nan());
        assert_eq!(number(&argv, "k"), Some(1.5));
        assert_eq!(js::to_string(Some(&num(&argv, "n"))), "1,2");
        assert_eq!(opt_str(&argv, "s"), Some(Some("a,b".into())));
        assert_eq!(opt_str(&argv, "none"), Some(None));
        assert_eq!(boolean(&argv, "b"), Some(true));
        assert_eq!(boolean(&argv, "none"), Some(false));
        assert_eq!((slice_end(5, f64::NAN), slice_end(5, -1.0), slice_end(5, 2.9), slice_end(5, f64::INFINITY)), (0, 4, 2, 5));
    }
}
