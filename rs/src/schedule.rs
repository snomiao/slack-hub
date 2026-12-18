//! `slack schedule send|ls|rm`: the yargs commands' handlers and
//! cmdScheduleSend, cmdScheduleList, cmdScheduleRm (ts/cli.ts), with the
//! post time as the TypeScript reads it (parsePostAt: a Unix ts of 10+
//! digits, or `new Date(…)` of the rest) and shows it in the confirm gate
//! (fmtPostAt: local time as `Intl` sv-SE prints it, with the zone's short
//! name from rs/src/postat_zones.rs, or on macOS, where bun uses Apple's ICU,
//! rs/src/postat_zones_macos.rs; then UTC).
//!
//! `new Date(string)` accepts far more than ISO 8601; this port reads the
//! ISO forms (`2026-12-25`, `2026-12-25T10:00`, `…:30.5Z`, `…+09:00`, a space
//! for the `T`) and a text with no digit at all (never a date), and hands
//! the rest back, before anything is sent. Errors reach yargs' `.fail` in
//! the TypeScript: their message as it is, exit 1.

use crate::api::{Api, Fail};
use crate::cache::{Cache, Lookups};
use crate::config::{Config, HandBack};
use crate::delete::{confirms, require_bot_token, self_identity, thrown};
use crate::middleware::Ready;
#[cfg(not(target_os = "macos"))]
use crate::postat_zones::{FORMULA, FROM_MS, NAMED, TO_MS};
#[cfg(target_os = "macos")]
use crate::postat_zones_macos::{FORMULA, FROM_MS, NAMED, TO_MS};
use crate::send::{arg_str, arg_truthy, token_of, truthy_code, Code, Stop};
use crate::yargs::Argv;
use crate::{gate, js, msgfmt, out, resolve, tz, urlguard};
use serde_json::{json, Map, Value};

/// `new Date(ms).toISOString()`; `None` where it throws (an Invalid Date).
pub fn iso_string(ms: f64) -> Option<String> {
    let t = msgfmt::utc(ms)?;
    let millis = (ms.trunc() as i64).rem_euclid(1000);
    let year = if (0..=9999).contains(&t.year) { format!("{:04}", t.year) } else { format!("{}{:06}", if t.year < 0 { '-' } else { '+' }, t.year.abs()) };
    Some(format!("{year}-{:02}-{:02}T{:02}:{:02}:{:02}.{millis:03}Z", t.month, t.day, t.hour, t.minute, t.second))
}

/// What parsePostAt makes of `--at`.
#[derive(Debug, PartialEq)]
pub enum PostAt {
    /// Seconds since the epoch.
    At(f64),
    /// `new Date(…)` is NaN: `Cannot parse time: <at>`.
    Unparsable,
}

fn days_in_month(y: i64, m: i64) -> i64 {
    match m {
        2 if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

fn num(s: &[u8]) -> Option<i64> {
    (!s.is_empty() && s.iter().all(u8::is_ascii_digit)).then(|| s.iter().fold(0, |n, d| n * 10 + i64::from(d - b'0')))
}

/// The ISO 8601 forms of `new Date(s)` this port reads: the date (UTC
/// midnight), or the date and `THH:mm[:ss[.s{1,3}]]` with `Z` or `±HH:MM`
/// (else local time). The fields: year, month, day, h, m, s, ms, and the
/// offset in minutes east (`None`: local, `Some(0)` for a date alone).
#[allow(clippy::type_complexity)]
fn iso_fields(s: &str) -> Option<([i64; 7], Option<i64>)> {
    let b = s.as_bytes();
    if b.len() < 10 || b[4] != b'-' || b[7] != b'-' {
        return None;
    }
    let (y, mo, d) = (num(&b[0..4])?, num(&b[5..7])?, num(&b[8..10])?);
    if !(1..=12).contains(&mo) || d < 1 || d > days_in_month(y, mo) || y < 1000 {
        return None;
    }
    if b.len() == 10 {
        return Some(([y, mo, d, 0, 0, 0, 0], Some(0)));
    }
    if b[10] != b'T' || b.len() < 16 || b[13] != b':' {
        return None;
    }
    let (h, mi) = (num(&b[11..13])?, num(&b[14..16])?);
    let mut i = 16;
    let (mut sec, mut ms) = (0, 0);
    if b.get(i) == Some(&b':') {
        sec = num(b.get(i + 1..i + 3)?)?;
        i += 3;
        if b.get(i) == Some(&b'.') {
            let n = b[i + 1..].iter().take_while(|c| c.is_ascii_digit()).count();
            if !(1..=3).contains(&n) {
                return None;
            }
            let frac = num(&b[i + 1..i + 1 + n])?;
            ms = frac * [100, 10, 1][n - 1];
            i += 1 + n;
        }
    }
    if h > 23 || mi > 59 || sec > 59 {
        return None;
    }
    let offset = match b.get(i) {
        None => None,
        Some(b'Z') if b.len() == i + 1 => Some(0),
        Some(&sign @ (b'+' | b'-')) if b.len() == i + 6 && b[i + 3] == b':' => {
            let (oh, om) = (num(&b[i + 1..i + 3])?, num(&b[i + 4..i + 6])?);
            if oh > 23 || om > 59 {
                return None;
            }
            Some(if sign == b'+' { oh * 60 + om } else { -(oh * 60 + om) })
        }
        _ => return None,
    };
    Some(([y, mo, d, h, mi, sec, ms], offset))
}

/// ts/cli.ts parsePostAt.
pub fn parse_post_at(cfg: &Config, at: &str) -> Result<PostAt, HandBack> {
    if at.len() >= 10 && at.bytes().all(|b| b.is_ascii_digit()) {
        return Ok(PostAt::At(js::parse_int(at)));
    }
    let s = at.replacen(' ', "T", 1);
    let Some((f, offset)) = iso_fields(&s) else {
        // A text with no digit is no date to JavaScript either.
        if !s.bytes().any(|b| b.is_ascii_digit()) {
            return Ok(PostAt::Unparsable);
        }
        return Err(HandBack);
    };
    let civil = jiff::civil::date(f[0] as i16, f[1] as i8, f[2] as i8).at(f[3] as i8, f[4] as i8, f[5] as i8, (f[6] * 1_000_000) as i32);
    let ms = match offset {
        Some(east) => {
            let utc = jiff::tz::TimeZone::UTC.to_ambiguous_timestamp(civil).unambiguous().map_err(|_| HandBack)?.as_millisecond();
            utc - east * 60_000
        }
        None => {
            // A local time in a gap or a fold: which one JavaScriptCore picks
            // is not proven here.
            let (name, zone) = tz::local_tz(cfg)?;
            let ms = zone.to_ambiguous_timestamp(civil).unambiguous().map_err(|_| HandBack)?.as_millisecond();
            tz::vouch_zone(name, &zone, ms)?;
            ms
        }
    };
    Ok(PostAt::At((ms as f64 / 1000.0).floor()))
}

/// The short name ICU gives an offset with no name of its own.
fn gmt(seconds: i32) -> Option<String> {
    if seconds == 0 {
        return Some("GMT".into());
    }
    if seconds % 60 != 0 {
        return None;
    }
    let a = seconds.abs();
    let (h, m) = (a / 3600, a % 3600 / 60);
    let sign = if seconds < 0 { '-' } else { '+' };
    Some(if m == 0 { format!("GMT{sign}{h}") } else { format!("GMT{sign}{h}:{m:02}") })
}

/// One platform's short names: its postat_zones FORMULA and NAMED.
type Names<'a> = (&'a [&'a str], &'a [(&'a str, &'a [(i32, &'a str)])]);

/// `Intl.DateTimeFormat("sv-SE", { …, timeZoneName: "short" }).format(ms)`
/// in `zone`, U+2212 as `-`; `None` outside what postat_zones.rs proves.
fn sv_se(zone: &str, ms: i64) -> Option<String> {
    // Where bun's zone data reads the moment otherwise (crate::tz::vouch).
    tz::vouch_zone(zone, &jiff::tz::TimeZone::get(zone).ok()?, ms).ok()?;
    sv_se_in((&FORMULA, &NAMED), zone, ms)
}

/// The same, from one platform's names.
fn sv_se_in((formula, named): Names, zone: &str, ms: i64) -> Option<String> {
    if !(FROM_MS..TO_MS).contains(&ms) {
        return None;
    }
    let tz = jiff::tz::TimeZone::get(zone).ok()?;
    let t = jiff::Timestamp::from_millisecond(ms).ok()?.to_zoned_datetime(tz);
    let offset = t.offset().seconds();
    let name = if formula.binary_search(&zone).is_ok() {
        gmt(offset)?
    } else {
        let at = named.binary_search_by(|(z, _)| (*z).cmp(zone)).ok()?;
        named[at].1.iter().find(|(o, _)| *o == offset)?.1.to_string()
    };
    Some(format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02} {name}", t.year(), t.month(), t.day(), t.hour(), t.minute(), t.second()))
}

/// ts/cli.ts fmtPostAt: the post time local (sv-SE) and in UTC.
pub fn fmt_post_at(cfg: &Config, post_at: f64) -> Result<String, HandBack> {
    let ms = post_at * 1000.0;
    let iso = iso_string(ms).ok_or(HandBack)?;
    let zone = tz::local_zone(cfg)?;
    let local = sv_se(zone, ms as i64).ok_or(HandBack)?;
    Ok(format!("{local} (local) / {iso} (Unix: {})", js::num_to_string(post_at)))
}


struct SendArgs {
    target: String,
    message: String,
    at: String,
    code: Option<Code>,
    allow_url_adjacent: bool,
    channel_id: Option<String>,
    user_id: Option<String>,
    cookie: Option<String>,
    as_bot: bool,
    target_override: Option<String>,
}

/// cmdScheduleSend.
fn cmd_schedule_send(api: &Api, cfg: &Config, token: &str, a: &SendArgs) -> Result<(), Stop> {
    let cookie = a.cookie.as_deref();
    let mut warn = |m: &str| out::err(m);
    urlguard::guard_url_boundaries(&a.message, a.allow_url_adjacent, &mut warn, &urlguard::ALL_SIDES, true).map_err(Stop::Error)?;
    let place = crate::send::target_thread(cfg, &a.target)?;
    let thread_ts = place.ts.clone().filter(|t| !t.is_empty());
    // What only the JavaScript can say is known before anything is sent.
    let post_at = parse_post_at(cfg, &a.at)?;
    let post_at_ms = match post_at {
        PostAt::At(s) => Some(s * 1000.0),
        PostAt::Unparsable => None,
    };
    let at_text = match (post_at_ms, &post_at) {
        (Some(ms), PostAt::At(s)) if iso_string(ms).is_some() => Some(fmt_post_at(cfg, *s)?),
        _ => None,
    };

    let channel_id = if let Some(c) = &a.channel_id {
        c.clone()
    } else if let Some(u) = &a.user_id {
        resolve::open_dm(api, token, u, cookie)?
    } else {
        resolve::resolve_channel(api, token, &place.r#ref, cookie)?
    };
    let PostAt::At(post_at) = post_at else { return Err(Stop::Error(format!("Cannot parse time: {}", a.at))) };
    let Some(post_at_date) = iso_string(post_at * 1000.0) else { return Err(Stop::Error("Invalid Date".into())) };
    let me = self_identity(api, token, cookie)?;
    let self_user = me.as_ref().map_or("", |s| s.user_id.as_str());
    if !a.as_bot && gate::is_self_dm_channel(api, token, &channel_id, Some(self_user), cookie) {
        out::err(&format!(
            "Warning: \"{}\" is a DM to yourself — Slack will NOT notify you when this fires.\n  To be notified, schedule it as the bot:  slack schedule send '{}' '...' --at '{}' --as-bot",
            a.target, a.target, a.at
        ));
    }
    let post_at_s = js::num_to_string(post_at);
    let code = gate::safety_code(&[&channel_id, &a.message, &post_at_s, self_user]);
    let dest_override = a.target_override.as_ref().map(|o| format!("  [{o} → {channel_id}]")).unwrap_or_default();
    if !confirms(a.code.as_ref(), &code) {
        let mut lookups = Lookups::new(Cache::new(cfg.home().join(".config").join("slack-cli").join("cache.json")));
        let recipient_tz = gate::recipient_tz(api, &mut lookups, token, &channel_id, cookie);
        let thread = thread_ts.as_ref().map(|t| format!(" (thread {t})")).unwrap_or_default();
        let lines = vec![
            "--- Scheduling message -----------------------".to_string(),
            gate::from_line(me.as_ref(), a.as_bot, Some(9)),
            format!("  To:      {}{thread}{dest_override}", place.r#ref),
            format!("  At:      {}", at_text.clone().unwrap_or_default()),
            format!("  Message: {}", a.message),
            "---------------------------------------------".to_string(),
        ];
        let clock = gate::clock_line(cfg, (post_at * 1000.0) as i64, recipient_tz.as_deref())?;
        gate::require_code(a.code.as_ref().map(|c| c.text.as_str()), &code, &lines, clock.as_deref());
    }

    let mut body = Map::new();
    body.insert("channel".into(), Value::from(channel_id.clone()));
    body.insert("text".into(), Value::from(a.message.clone()));
    body.insert("post_at".into(), Value::from(post_at as i64));
    body.insert("blocks".into(), json!([{ "type": "markdown", "text": a.message }]));
    if let Some(t) = &thread_ts {
        body.insert("thread_ts".into(), Value::from(t.clone()));
    }
    out::commit_write("chat.scheduleMessage");
    let resp = api.post(token, "chat.scheduleMessage", &Value::Object(body), cookie)?;
    let id = js::to_string(Some(js::coalesce(js::get(Some(&resp), "scheduled_message_id"), None).unwrap_or(&Value::String(String::new()))));
    out::out(&format!("✓ Scheduled (id: {id}, at: {post_at_date})"));
    if a.as_bot {
        out::err(&format!(
            "  Scheduled as the bot — the user token cannot see or cancel it. Use the same flag:\n    slack schedule ls --as-bot\n    slack schedule rm '{}' {id} --as-bot",
            a.target
        ));
        if channel_id.starts_with('D') {
            if let Some(lines) = crate::doctor::bot_dm_note(api, token, &a.target) {
                for line in lines {
                    out::err(&line);
                }
            }
        }
    }
    Ok(())
}

/// The `schedule send` handler.
pub fn send(ready: &Ready, argv: &Argv) -> ! {
    let (target_s, message) = (arg_str(argv, "target").unwrap_or_default(), arg_str(argv, "message").unwrap_or_default());
    if js::trim(&message).is_empty() {
        out::err("Error: message is empty");
        out::exit(1);
    }
    let at = arg_str(argv, "at").unwrap_or_default();
    let (code, channel_id, user_id) = (truthy_code(argv), arg_truthy(argv, "channel-id"), arg_truthy(argv, "user-id"));
    let mut target_override = channel_id.as_ref().map(|c| format!("--channel-id {c}"));
    if let Some(u) = &user_id {
        target_override = Some(format!("--user-id {u}"));
    }
    let cfg = &ready.cfg;
    let Ok(api) = Api::new(cfg) else { out::hand_back() };
    let mut a = SendArgs {
        target: target_s,
        message,
        at,
        code,
        allow_url_adjacent: js::truthy(argv.get("allow-url-adjacent")),
        channel_id,
        user_id,
        cookie: None,
        as_bot: false,
        target_override,
    };
    let user_token = token_of(ready);
    let token = if js::truthy(argv.get("as-bot")) {
        let bot = require_bot_token(ready);
        if a.channel_id.is_none() && a.user_id.is_none() && a.target.starts_with('@') {
            ready.tok();
            match resolve::resolve_user_id(&api, &user_token, &a.target, ready.cookie.as_deref()) {
                Ok(u) => a.user_id = Some(u),
                Err(Fail::HandBack) => out::hand_back(),
                Err(e) => {
                    out::err(&format!(
                        "Error: could not resolve {} to a user for the bot DM.\n  {}\n  Tip: pass --user-id <Uxxxx> to skip the lookup.",
                        a.target,
                        e.message()
                    ));
                    out::exit(1);
                }
            }
        }
        a.as_bot = true;
        bot
    } else {
        ready.tok();
        a.cookie = ready.cookie.clone().filter(|c| !c.is_empty());
        user_token
    };
    match cmd_schedule_send(&api, cfg, &token, &a) {
        Ok(()) => out::exit(0),
        Err(e) => thrown(e),
    }
}

/// botDmForTarget: the handle resolved on the user token, the DM opened on
/// the bot's.
fn bot_dm_for_target(api: &Api, ready: &Ready, target_s: &str, bot: &str) -> Result<String, Stop> {
    let user_token = token_of(ready);
    ready.tok();
    let u = resolve::resolve_user_id(api, &user_token, target_s, ready.cookie.as_deref())?;
    Ok(resolve::open_dm(api, bot, &u, None)?)
}

/// cmdScheduleList: one line per scheduled message, printed as it goes.
/// What Slack sends is read as the TypeScript's loop reads it: a list that
/// is not one, a message that is null or not an object, a time that is no
/// date, a text that is not a string fail with bun's own message (the lines
/// before it printed).
fn cmd_schedule_list(api: &Api, token: &str, target_s: Option<&str>, channel_id: Option<&str>, cookie: Option<&str>) -> Result<(), Stop> {
    let channel = match (channel_id.filter(|c| !c.is_empty()), target_s.filter(|t| !t.is_empty())) {
        (Some(c), _) => Some(c.to_string()),
        (None, Some(t)) => Some(resolve::resolve_channel(api, token, t, cookie)?),
        _ => None,
    };
    let params: Vec<(&str, &str)> = channel.as_deref().filter(|c| !c.is_empty()).map(|c| vec![("channel", c)]).unwrap_or_default();
    let resp = api.get(token, "chat.scheduledMessages.list", &params, cookie)?;
    let none = || {
        out::out("(no scheduled messages)");
        Ok(())
    };
    // `resp.scheduled_messages ?? []`, `msgs.length === 0`, `for (const m of msgs)`.
    let msgs = match js::coalesce(js::get(Some(&resp), "scheduled_messages"), None) {
        None => return none(),
        Some(Value::Array(a)) if a.is_empty() => return none(),
        Some(Value::Array(a)) => a,
        Some(Value::String(t)) if t.is_empty() => return none(),
        // Each character is a message with no post_at.
        Some(Value::String(_)) => return Err(Stop::Error(INVALID_DATE.into())),
        Some(Value::Object(o)) if o.get("length").and_then(Value::as_f64) == Some(0.0) => return none(),
        Some(Value::Object(_)) => return Err(Stop::Error("{} is not iterable".into())),
        Some(Value::Number(_)) => return Err(Stop::Error("number is not iterable".into())),
        Some(v) => return Err(Stop::Error(format!("{} is not iterable", js::to_string(Some(v))))),
    };
    for m in msgs {
        // `new Date(m.post_at * 1000).toISOString()`.
        let post_at = match m {
            Value::Null => return Err(Stop::Error("null is not an object (evaluating 'm.post_at')".into())),
            Value::Object(_) => js::to_number(js::get(Some(m), "post_at")),
            _ => f64::NAN,
        };
        let at = iso_string(post_at * 1000.0).ok_or_else(|| Stop::Error(INVALID_DATE.into()))?;
        // `m.text.split("\n")[0]?.slice(0, 80) ?? ""`.
        let text = match js::get(Some(m), "text") {
            Some(Value::String(t)) => t,
            None => return Err(Stop::Error("undefined is not an object (evaluating 'm.text.split')".into())),
            Some(Value::Null) => return Err(Stop::Error("null is not an object (evaluating 'm.text.split')".into())),
            Some(_) => return Err(Stop::Error("m.text.split is not a function. (In 'm.text.split(`\n`)', 'm.text.split' is undefined)".into())),
        };
        let first = js::slice_utf16(text.split('\n').next().unwrap_or(""), 80);
        out::out(&format!("{}  {at}  [{}]  {first}", js::to_string(js::get(Some(m), "id")), js::to_string(js::get(Some(m), "channel_id"))));
    }
    Ok(())
}

/// The RangeError bun's `toISOString` throws for a time that is no date.
const INVALID_DATE: &str = "Invalid Date";

/// The `schedule ls` handler.
pub fn ls(ready: &Ready, argv: &Argv) -> ! {
    let (target_s, channel_arg) = (arg_str(argv, "target"), arg_str(argv, "channel-id"));
    let Ok(api) = Api::new(&ready.cfg) else { out::hand_back() };
    let listed = if js::truthy(argv.get("as-bot")) {
        let bot = require_bot_token(ready);
        let mut channel_id = channel_arg;
        if channel_id.as_deref().is_none_or(str::is_empty) && target_s.as_deref().is_some_and(|t| t.starts_with('@')) {
            channel_id = Some(bot_dm_for_target(&api, ready, target_s.as_deref().unwrap_or_default(), &bot).unwrap_or_else(|e| thrown(e)));
        }
        cmd_schedule_list(&api, &bot, target_s.as_deref(), channel_id.as_deref(), None)
    } else {
        let token = token_of(ready);
        ready.tok();
        cmd_schedule_list(&api, &token, target_s.as_deref(), channel_arg.as_deref(), ready.cookie.as_deref())
    };
    match listed {
        Ok(()) => out::exit(0),
        Err(e) => thrown(e),
    }
}

struct RmArgs {
    target: String,
    id: String,
    code: Option<Code>,
    channel_id: Option<String>,
    cookie: Option<String>,
    as_bot: bool,
    target_override: Option<String>,
}

/// cmdScheduleRm.
fn cmd_schedule_rm(api: &Api, cfg: &Config, token: &str, a: &RmArgs) -> Result<(), Stop> {
    let cookie = a.cookie.as_deref();
    let channel_id = match &a.channel_id {
        Some(c) => c.clone(),
        None => resolve::resolve_channel(api, token, &a.target, cookie)?,
    };
    let me = self_identity(api, token, cookie)?;
    let code = gate::safety_code(&[&channel_id, &a.id, me.as_ref().map_or("", |s| s.user_id.as_str())]);
    if !confirms(a.code.as_ref(), &code) {
        let over = a.target_override.as_ref().map(|o| format!("  [{o} → {channel_id}]")).unwrap_or_default();
        let lines = vec![
            "--- Deleting scheduled message ---------------".to_string(),
            gate::from_line(me.as_ref(), a.as_bot, Some(9)),
            format!("  Channel: {}{over}", a.target),
            format!("  ID:      {}", a.id),
            "---------------------------------------------".to_string(),
        ];
        let clock = gate::clock_line(cfg, crate::quiet::now_ms(), None)?;
        gate::require_code(a.code.as_ref().map(|c| c.text.as_str()), &code, &lines, clock.as_deref());
    }
    out::commit_write("chat.deleteScheduledMessage");
    api.post(token, "chat.deleteScheduledMessage", &json!({ "channel": channel_id, "scheduled_message_id": a.id }), cookie)?;
    out::out(&format!("✓ Deleted scheduled message {}", a.id));
    Ok(())
}

/// The `schedule rm` handler.
pub fn rm(ready: &Ready, argv: &Argv) -> ! {
    let (target_s, id) = (arg_str(argv, "target").unwrap_or_default(), arg_str(argv, "id").unwrap_or_default());
    let (code, channel_id) = (truthy_code(argv), arg_truthy(argv, "channel-id"));
    let target_override = channel_id.as_ref().map(|c| format!("--channel-id {c}"));
    let cfg = &ready.cfg;
    let Ok(api) = Api::new(cfg) else { out::hand_back() };
    let mut a = RmArgs { target: target_s, id, code, channel_id, cookie: None, as_bot: false, target_override };
    let token = if js::truthy(argv.get("as-bot")) {
        let bot = require_bot_token(ready);
        if a.channel_id.is_none() && a.target.starts_with('@') {
            a.channel_id = Some(bot_dm_for_target(&api, ready, &a.target, &bot).unwrap_or_else(|e| thrown(e)));
        }
        a.as_bot = true;
        bot
    } else {
        a.cookie = ready.cookie.clone().filter(|c| !c.is_empty());
        let t = token_of(ready);
        ready.tok();
        t
    };
    match cmd_schedule_rm(&api, cfg, &token, &a) {
        Ok(()) => out::exit(0),
        Err(e) => thrown(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{postat_zones as linux, postat_zones_macos as macos};

    #[test]
    fn iso_strings() {
        assert_eq!(iso_string(0.0).as_deref(), Some("1970-01-01T00:00:00.000Z"));
        assert_eq!(iso_string(1_786_352_400_000.0).as_deref(), Some("2026-08-10T09:00:00.000Z"));
        assert_eq!(iso_string(-1500.0).as_deref(), Some("1969-12-31T23:59:58.500Z"));
        assert_eq!(iso_string(1_700_000_000_500.7).as_deref(), Some("2023-11-14T22:13:20.500Z"));
        assert_eq!(iso_string(253_402_300_800_000.0).as_deref(), Some("+010000-01-01T00:00:00.000Z"));
        assert_eq!(iso_string(8.64e15).as_deref(), Some("+275760-09-13T00:00:00.000Z"));
        assert_eq!(iso_string(8.64e15 + 1.0), None);
        assert_eq!(iso_string(f64::NAN), None);
    }

    #[test]
    fn short_names() {
        assert_eq!(gmt(32400).as_deref(), Some("GMT+9"));
        assert_eq!(gmt(-16200).as_deref(), Some("GMT-4:30"));
        assert_eq!(gmt(0).as_deref(), Some("GMT"));
        assert_eq!((linux::FROM_MS, linux::TO_MS), (macos::FROM_MS, macos::TO_MS));
        // Each platform's table, but for the moments in a stretch its bun
        // reads otherwise (tz::READ_DIFFERENTLY): its names, and what bun
        // printed at its SAMPLES.
        type Platform<'a> = (Names<'a>, &'a [i64], &'a [(&'a str, [&'a str; 4])], &'a [(&'a str, &'a str, &'a str)]);
        let platforms: [Platform; 2] = [
            ((&linux::FORMULA, &linux::NAMED), &linux::SAMPLES, &linux::STAMPS, tz::READ_DIFFERENTLY_ICU),
            ((&macos::FORMULA, &macos::NAMED), &macos::SAMPLES, &macos::STAMPS, tz::READ_DIFFERENTLY_MACOS),
        ];
        for (names, samples, stamps, listed) in platforms {
            assert!(names.0.windows(2).all(|w| w[0] < w[1]));
            assert!(names.1.windows(2).all(|w| w[0].0 < w[1].0));
            let mut differ = Vec::new();
            for (zone, stamps) in stamps {
                for (t, want) in samples.iter().zip(stamps) {
                    if tz::listed_in(listed, zone, *t) {
                        continue;
                    }
                    if sv_se_in(names, zone, *t).as_deref() != Some(want) {
                        differ.push((zone, t, want, sv_se_in(names, zone, *t)));
                    }
                }
            }
            assert_eq!(differ, vec![], "zones where jiff's offsets or the names are not bun's");
            assert_eq!(sv_se_in(names, "Asia/Tokyo", FROM_MS - 1), None);
            assert_eq!(sv_se_in(names, "Asia/Tokyo", TO_MS), None);
            assert_eq!(sv_se_in(names, "Europe/Kaliningrad", 1_786_352_400_000), None);
        }
        // Apple's ICU says `GMT+0` in London's winter, where bun's own says `GMT`.
        let london = 1_768_478_407_000;
        assert_eq!(sv_se_in((&linux::FORMULA, &linux::NAMED), "Europe/London", london).as_deref(), Some("2026-01-15 12:00:07 GMT"));
        assert_eq!(sv_se_in((&macos::FORMULA, &macos::NAMED), "Europe/London", london).as_deref(), Some("2026-01-15 12:00:07 GMT+0"));
    }
}
