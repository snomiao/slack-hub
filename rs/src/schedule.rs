//! `slack schedule send|ls|rm`: the yargs commands' handlers and
//! cmdScheduleSend, cmdScheduleList, cmdScheduleRm (ts/cli.ts), with the
//! post time as the TypeScript reads it (parsePostAt: a Unix ts of 10+
//! digits, or `new Date(…)` of the rest) and shows it in the confirm gate
//! (fmtPostAt: local time as `Intl` sv-SE prints it, with the zone's short
//! name from rs/src/postat_zones.rs, or on macOS, where bun uses Apple's ICU,
//! rs/src/postat_zones_macos.rs; then UTC).
//!
//! `new Date(string)` accepts far more than ISO 8601: rs/src/js_date.rs reads
//! it as bun does (`Dec 25 2026 10:00`, `2026/12/25 10:00 PM`, `+0900`, …).
//! Errors reach yargs' `.fail` in the TypeScript: their message as it is,
//! exit 1.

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
use crate::{gate, js, js_date, msgfmt, out, resolve, tz, urlguard};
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

/// ts/cli.ts parsePostAt: a Unix ts of 10+ digits, else `new Date(at)` with
/// its first space a `T` (crate::js_date, with the local zone's offset as
/// JavaScriptCore takes it). Never `Err`.
pub fn parse_post_at(cfg: &Config, at: &str) -> Result<PostAt, HandBack> {
    if at.len() >= 10 && at.bytes().all(|b| b.is_ascii_digit()) {
        return Ok(PostAt::At(js::parse_int(at)));
    }
    let Some((date, local)) = js_date::parse(&at.replacen(' ', "T", 1)) else { return Ok(PostAt::Unparsable) };
    let ms = if local { date - tz::offset_from_local(cfg, date as i64) as f64 } else { date };
    Ok(match js_date::time_clip(ms) {
        Some(ms) => PostAt::At((ms / 1000.0).floor()),
        None => PostAt::Unparsable,
    })
}

/// The short name ICU gives an offset with no name of its own: `GMT`,
/// `GMT+9`, `GMT-4:30`, `GMT+9:18:59`.
fn gmt(seconds: i32) -> String {
    if seconds == 0 {
        return "GMT".into();
    }
    let a = seconds.abs();
    let (h, m, s) = (a / 3600, a % 3600 / 60, a % 60);
    let sign = if seconds < 0 { '-' } else { '+' };
    match (m, s) {
        (0, 0) => format!("GMT{sign}{h}"),
        (_, 0) => format!("GMT{sign}{h}:{m:02}"),
        _ => format!("GMT{sign}{h}:{m:02}:{s:02}"),
    }
}

// The tables were recorded over [FROM_MS, TO_MS), 2000 to 2040; a zone's
// names are taken to hold before and after as well (bun differs for a few
// zones long past: Berlin was `GMT+1` in 1960, not `CET`).
const _: () = assert!(FROM_MS < TO_MS);

/// One platform's short names: its postat_zones FORMULA and NAMED.
type Names<'a> = (&'a [&'a str], &'a [(&'a str, &'a [(i32, &'a str)])]);

/// The short name of a zone at an offset (seconds east) that is or is not
/// daylight saving time. A zone of FORMULA is its offset's; one of NAMED
/// has its names by offset. rs/postat.gen.mjs leaves out the zones where
/// one offset has had two names (Istanbul's +3 was EEST, and is GMT+3 since
/// it keeps summer time all year): their metazone's names are the ones for
/// standard and summer time, Morocco's western European, the rest's
/// central and eastern; any other offset is the offset's.
fn short_name((formula, named): Names, zone: &str, ms: i64, offset: i32, dst: bool) -> String {
    for z in [Some(zone), tz::bun_canonical(zone)].into_iter().flatten() {
        if formula.binary_search(&z).is_ok() {
            return gmt(offset);
        }
        if let Ok(at) = named.binary_search_by(|(n, _)| (*n).cmp(z)) {
            return named[at].1.iter().find(|(o, _)| *o == offset).map_or_else(|| gmt(offset), |(_, n)| (*n).to_string());
        }
    }
    let western = matches!(tz::bun_canonical(zone).unwrap_or(zone), "Africa/Casablanca" | "Africa/El_Aaiun");
    // Morocco kept summer time all year from October 2018 until September
    // 2026 (in jiff's data, which keeps +1 as summer time): ICU named the
    // offsets then, not the metazone.
    const MOROCCO_ON_PLUS_ONE: std::ops::Range<i64> = 1_540_692_000_000..1_789_866_000_000;
    if western && MOROCCO_ON_PLUS_ONE.contains(&ms) {
        return if offset == 0 { "GMT+0".into() } else { gmt(offset) };
    }
    let name = match (western, offset, dst) {
        (true, 0, false) => "WET",
        (true, 3600, true) => "WEST",
        (false, 3600, false) => "CET",
        (false, 7200, true) => "CEST",
        (false, 7200, false) => "EET",
        (false, 10800, true) => "EEST",
        _ => return gmt(offset),
    };
    name.to_string()
}

/// `Intl.DateTimeFormat("sv-SE", { …, timeZoneName: "short" }).format(ms)`
/// in `zone`, U+2212 as `-`: the year as it is (`10000`), and before year 1
/// as the year of its era (`2` for −1).
fn sv_se(zone: &str, ms: i64) -> String {
    sv_se_in((&FORMULA, &NAMED), zone, ms)
}

/// The same, from one platform's names.
fn sv_se_in(names: Names, zone: &str, ms: i64) -> String {
    let jz = jiff::tz::TimeZone::get(zone).unwrap_or(jiff::tz::TimeZone::UTC);
    let (t, years, offset, dst) = tz::zoned(&jz, ms);
    let year = i64::from(t.year()) + years;
    let year = if year <= 0 { 1 - year } else { year };
    let name = short_name(names, zone, ms, offset, dst);
    format!("{year}-{:02}-{:02} {:02}:{:02}:{:02} {name}", t.month(), t.day(), t.hour(), t.minute(), t.second())
}

/// ts/cli.ts fmtPostAt: the post time local (sv-SE) and in UTC. For a time
/// past what a Date holds the TypeScript dies on Intl's RangeError; so does
/// this, in one line. Never `Err`.
pub fn fmt_post_at(cfg: &Config, post_at: f64) -> Result<String, HandBack> {
    let ms = post_at * 1000.0;
    let Some(iso) = iso_string(ms) else {
        out::err("RangeError: date value is not finite in DateTimeFormat format()");
        out::exit(1)
    };
    let zone = tz::local_zone(cfg)?;
    let local = sv_se(zone, ms.trunc() as i64);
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

    /// tests/parity/post-at.json: parsePostAt under bun, for a corpus of
    /// `--at` values in several local zones (tests/parity/post-at.ts).
    #[test]
    fn post_at_as_bun_reads_it() {
        let doc: serde_json::Value = serde_json::from_str(include_str!("../../tests/parity/post-at.json")).expect("post-at.json");
        let mut wrong = Vec::new();
        let records = doc["records"].as_array().expect("records");
        for r in records {
            let (zone, at) = (r["tz"].as_str().unwrap(), r["at"].as_str().unwrap());
            let cfg = Config::for_tests(&[("TZ", zone)]);
            let got = match parse_post_at(&cfg, at) {
                Ok(PostAt::At(s)) => Some(s),
                Ok(PostAt::Unparsable) => None,
                Err(_) => unreachable!(),
            };
            if got != r["out"].as_f64() {
                wrong.push(format!("TZ={zone} {at:?}: {got:?}, bun {}", r["out"]));
            }
        }
        assert!(records.len() > 1000);
        assert_eq!(wrong, Vec::<String>::new());
    }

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

    /// A zone's short names over 2000-2040 as bun 1.4.4 printed them at
    /// 00:00 UTC of every day: (first day, days, name). Recorded with
    /// `Intl.DateTimeFormat("sv-SE", { hour: "2-digit", timeZoneName:
    /// "short", timeZone })` from bun's own ICU (Linux) and Apple's (macOS).
    type Runs = &'static [(&'static str, &'static [(&'static str, u32, &'static str)])];
    #[rustfmt::skip]
    const MIXED_LINUX: Runs = &[
    ("Africa/Casablanca", &[("2000-01-01", 3074, "WET"), ("2008-06-01", 92, "WEST"), ("2008-09-01", 273, "WET"), ("2009-06-01", 81, "WEST"), ("2009-08-21", 254, "WET"), ("2010-05-02", 98, "WEST"), ("2010-08-08", 238, "WET"), ("2011-04-03", 119, "WEST"), ("2011-07-31", 274, "WET"), ("2012-04-30", 82, "WEST"), ("2012-07-21", 31, "WET"), ("2012-08-21", 41, "WEST"), ("2012-10-01", 210, "WET"), ("2013-04-29", 70, "WEST"), ("2013-07-08", 34, "WET"), ("2013-08-11", 78, "WEST"), ("2013-10-28", 154, "WET"), ("2014-03-31", 90, "WEST"), ("2014-06-29", 35, "WET"), ("2014-08-03", 85, "WEST"), ("2014-10-27", 154, "WET"), ("2015-03-30", 77, "WEST"), ("2015-06-15", 35, "WET"), ("2015-07-20", 98, "WEST"), ("2015-10-26", 154, "WET"), ("2016-03-28", 70, "WEST"), ("2016-06-06", 35, "WET"), ("2016-07-11", 112, "WEST"), ("2016-10-31", 147, "WET"), ("2017-03-27", 56, "WEST"), ("2017-05-22", 42, "WET"), ("2017-07-03", 119, "WEST"), ("2017-10-30", 147, "WET"), ("2018-03-26", 49, "WEST"), ("2018-05-14", 35, "WET"), ("2018-06-18", 133, "WEST"), ("2018-10-29", 189, "GMT+1"), ("2019-05-06", 35, "GMT+0"), ("2019-06-10", 315, "GMT+1"), ("2020-04-20", 42, "GMT+0"), ("2020-06-01", 315, "GMT+1"), ("2021-04-12", 35, "GMT+0"), ("2021-05-17", 315, "GMT+1"), ("2022-03-28", 42, "GMT+0"), ("2022-05-09", 315, "GMT+1"), ("2023-03-20", 35, "GMT+0"), ("2023-04-24", 322, "GMT+1"), ("2024-03-11", 35, "GMT+0"), ("2024-04-15", 315, "GMT+1"), ("2025-02-24", 42, "GMT+0"), ("2025-04-07", 315, "GMT+1"), ("2026-02-16", 35, "GMT+0"), ("2026-03-23", 322, "GMT+1"), ("2027-02-08", 35, "GMT+0"), ("2027-03-15", 315, "GMT+1"), ("2028-01-24", 42, "GMT+0"), ("2028-03-06", 315, "GMT+1"), ("2029-01-15", 35, "GMT+0"), ("2029-02-19", 315, "GMT+1"), ("2029-12-31", 42, "GMT+0"), ("2030-02-11", 315, "GMT+1"), ("2030-12-23", 35, "GMT+0"), ("2031-01-27", 322, "GMT+1"), ("2031-12-15", 35, "GMT+0"), ("2032-01-19", 315, "GMT+1"), ("2032-11-29", 42, "GMT+0"), ("2033-01-10", 315, "GMT+1"), ("2033-11-21", 35, "GMT+0"), ("2033-12-26", 315, "GMT+1"), ("2034-11-06", 42, "GMT+0"), ("2034-12-18", 315, "GMT+1"), ("2035-10-29", 42, "GMT+0"), ("2035-12-10", 315, "GMT+1"), ("2036-10-20", 35, "GMT+0"), ("2036-11-24", 315, "GMT+1"), ("2037-10-05", 42, "GMT+0"), ("2037-11-16", 315, "GMT+1"), ("2038-09-27", 35, "GMT+0"), ("2038-11-01", 322, "GMT+1"), ("2039-09-19", 35, "GMT+0"), ("2039-10-24", 315, "GMT+1"), ("2040-09-03", 42, "GMT+0"), ("2040-10-15", 78, "GMT+1")]),
    ("Africa/El_Aaiun", &[("2000-01-01", 3074, "WET"), ("2008-06-01", 92, "WEST"), ("2008-09-01", 273, "WET"), ("2009-06-01", 81, "WEST"), ("2009-08-21", 254, "WET"), ("2010-05-02", 98, "WEST"), ("2010-08-08", 238, "WET"), ("2011-04-03", 119, "WEST"), ("2011-07-31", 274, "WET"), ("2012-04-30", 82, "WEST"), ("2012-07-21", 31, "WET"), ("2012-08-21", 41, "WEST"), ("2012-10-01", 210, "WET"), ("2013-04-29", 70, "WEST"), ("2013-07-08", 34, "WET"), ("2013-08-11", 78, "WEST"), ("2013-10-28", 154, "WET"), ("2014-03-31", 90, "WEST"), ("2014-06-29", 35, "WET"), ("2014-08-03", 85, "WEST"), ("2014-10-27", 154, "WET"), ("2015-03-30", 77, "WEST"), ("2015-06-15", 35, "WET"), ("2015-07-20", 98, "WEST"), ("2015-10-26", 154, "WET"), ("2016-03-28", 70, "WEST"), ("2016-06-06", 35, "WET"), ("2016-07-11", 112, "WEST"), ("2016-10-31", 147, "WET"), ("2017-03-27", 56, "WEST"), ("2017-05-22", 42, "WET"), ("2017-07-03", 119, "WEST"), ("2017-10-30", 147, "WET"), ("2018-03-26", 49, "WEST"), ("2018-05-14", 35, "WET"), ("2018-06-18", 133, "WEST"), ("2018-10-29", 189, "GMT+1"), ("2019-05-06", 35, "GMT+0"), ("2019-06-10", 315, "GMT+1"), ("2020-04-20", 42, "GMT+0"), ("2020-06-01", 315, "GMT+1"), ("2021-04-12", 35, "GMT+0"), ("2021-05-17", 315, "GMT+1"), ("2022-03-28", 42, "GMT+0"), ("2022-05-09", 315, "GMT+1"), ("2023-03-20", 35, "GMT+0"), ("2023-04-24", 322, "GMT+1"), ("2024-03-11", 35, "GMT+0"), ("2024-04-15", 315, "GMT+1"), ("2025-02-24", 42, "GMT+0"), ("2025-04-07", 315, "GMT+1"), ("2026-02-16", 35, "GMT+0"), ("2026-03-23", 322, "GMT+1"), ("2027-02-08", 35, "GMT+0"), ("2027-03-15", 315, "GMT+1"), ("2028-01-24", 42, "GMT+0"), ("2028-03-06", 315, "GMT+1"), ("2029-01-15", 35, "GMT+0"), ("2029-02-19", 315, "GMT+1"), ("2029-12-31", 42, "GMT+0"), ("2030-02-11", 315, "GMT+1"), ("2030-12-23", 35, "GMT+0"), ("2031-01-27", 322, "GMT+1"), ("2031-12-15", 35, "GMT+0"), ("2032-01-19", 315, "GMT+1"), ("2032-11-29", 42, "GMT+0"), ("2033-01-10", 315, "GMT+1"), ("2033-11-21", 35, "GMT+0"), ("2033-12-26", 315, "GMT+1"), ("2034-11-06", 42, "GMT+0"), ("2034-12-18", 315, "GMT+1"), ("2035-10-29", 42, "GMT+0"), ("2035-12-10", 315, "GMT+1"), ("2036-10-20", 35, "GMT+0"), ("2036-11-24", 315, "GMT+1"), ("2037-10-05", 42, "GMT+0"), ("2037-11-16", 315, "GMT+1"), ("2038-09-27", 35, "GMT+0"), ("2038-11-01", 322, "GMT+1"), ("2039-09-19", 35, "GMT+0"), ("2039-10-24", 315, "GMT+1"), ("2040-09-03", 42, "GMT+0"), ("2040-10-15", 78, "GMT+1")]),
    ("Africa/Tripoli", &[("2000-01-01", 4697, "EET"), ("2012-11-10", 139, "CET"), ("2013-03-29", 210, "CEST"), ("2013-10-25", 9930, "EET")]),
    ("Asia/Amman", &[("2000-01-01", 89, "EET"), ("2000-03-30", 183, "EEST"), ("2000-09-29", 181, "EET"), ("2001-03-29", 183, "EEST"), ("2001-09-28", 182, "EET"), ("2002-03-29", 182, "EEST"), ("2002-09-27", 182, "EET"), ("2003-03-28", 210, "EEST"), ("2003-10-24", 154, "EET"), ("2004-03-26", 203, "EEST"), ("2004-10-15", 168, "EET"), ("2005-04-01", 182, "EEST"), ("2005-09-30", 182, "EET"), ("2006-03-31", 210, "EEST"), ("2006-10-27", 154, "EET"), ("2007-03-30", 210, "EEST"), ("2007-10-26", 154, "EET"), ("2008-03-28", 217, "EEST"), ("2008-10-31", 147, "EET"), ("2009-03-27", 217, "EEST"), ("2009-10-30", 147, "EET"), ("2010-03-26", 217, "EEST"), ("2010-10-29", 154, "EET"), ("2011-04-01", 210, "EEST"), ("2011-10-28", 154, "EET"), ("2012-03-30", 630, "EEST"), ("2013-12-20", 98, "EET"), ("2014-03-28", 217, "EEST"), ("2014-10-31", 147, "EET"), ("2015-03-27", 217, "EEST"), ("2015-10-30", 154, "EET"), ("2016-04-01", 210, "EEST"), ("2016-10-28", 154, "EET"), ("2017-03-31", 210, "EEST"), ("2017-10-27", 154, "EET"), ("2018-03-30", 210, "EEST"), ("2018-10-26", 154, "EET"), ("2019-03-29", 210, "EEST"), ("2019-10-25", 154, "EET"), ("2020-03-27", 217, "EEST"), ("2020-10-30", 147, "EET"), ("2021-03-26", 217, "EEST"), ("2021-10-29", 119, "EET"), ("2022-02-25", 245, "EEST"), ("2022-10-28", 6640, "GMT+3")]),
    ("Asia/Damascus", &[("2000-01-01", 91, "EET"), ("2000-04-01", 183, "EEST"), ("2000-10-01", 182, "EET"), ("2001-04-01", 183, "EEST"), ("2001-10-01", 182, "EET"), ("2002-04-01", 183, "EEST"), ("2002-10-01", 182, "EET"), ("2003-04-01", 183, "EEST"), ("2003-10-01", 183, "EET"), ("2004-04-01", 183, "EEST"), ("2004-10-01", 182, "EET"), ("2005-04-01", 183, "EEST"), ("2005-10-01", 182, "EET"), ("2006-04-01", 174, "EEST"), ("2006-09-22", 189, "EET"), ("2007-03-30", 217, "EEST"), ("2007-11-02", 154, "EET"), ("2008-04-04", 211, "EEST"), ("2008-11-01", 146, "EET"), ("2009-03-27", 217, "EEST"), ("2009-10-30", 154, "EET"), ("2010-04-02", 210, "EEST"), ("2010-10-29", 154, "EET"), ("2011-04-01", 210, "EEST"), ("2011-10-28", 154, "EET"), ("2012-03-30", 210, "EEST"), ("2012-10-26", 154, "EET"), ("2013-03-29", 210, "EEST"), ("2013-10-25", 154, "EET"), ("2014-03-28", 217, "EEST"), ("2014-10-31", 147, "EET"), ("2015-03-27", 217, "EEST"), ("2015-10-30", 147, "EET"), ("2016-03-25", 217, "EEST"), ("2016-10-28", 154, "EET"), ("2017-03-31", 210, "EEST"), ("2017-10-27", 154, "EET"), ("2018-03-30", 210, "EEST"), ("2018-10-26", 154, "EET"), ("2019-03-29", 210, "EEST"), ("2019-10-25", 154, "EET"), ("2020-03-27", 217, "EEST"), ("2020-10-30", 147, "EET"), ("2021-03-26", 217, "EEST"), ("2021-10-29", 147, "EET"), ("2022-03-25", 217, "EEST"), ("2022-10-28", 6640, "GMT+3")]),
    ("Asia/Famagusta", &[("2000-01-01", 86, "EET"), ("2000-03-27", 217, "EEST"), ("2000-10-30", 147, "EET"), ("2001-03-26", 217, "EEST"), ("2001-10-29", 154, "EET"), ("2002-04-01", 210, "EEST"), ("2002-10-28", 154, "EET"), ("2003-03-31", 210, "EEST"), ("2003-10-27", 154, "EET"), ("2004-03-29", 217, "EEST"), ("2004-11-01", 147, "EET"), ("2005-03-28", 217, "EEST"), ("2005-10-31", 147, "EET"), ("2006-03-27", 217, "EEST"), ("2006-10-30", 147, "EET"), ("2007-03-26", 217, "EEST"), ("2007-10-29", 154, "EET"), ("2008-03-31", 210, "EEST"), ("2008-10-27", 154, "EET"), ("2009-03-30", 210, "EEST"), ("2009-10-26", 154, "EET"), ("2010-03-29", 217, "EEST"), ("2010-11-01", 147, "EET"), ("2011-03-28", 217, "EEST"), ("2011-10-31", 147, "EET"), ("2012-03-26", 217, "EEST"), ("2012-10-29", 154, "EET"), ("2013-04-01", 210, "EEST"), ("2013-10-28", 154, "EET"), ("2014-03-31", 210, "EEST"), ("2014-10-27", 154, "EET"), ("2015-03-30", 210, "EEST"), ("2015-10-26", 154, "EET"), ("2016-03-28", 164, "EEST"), ("2016-09-08", 417, "GMT+3"), ("2017-10-30", 147, "EET"), ("2018-03-26", 217, "EEST"), ("2018-10-29", 154, "EET"), ("2019-04-01", 210, "EEST"), ("2019-10-28", 154, "EET"), ("2020-03-30", 210, "EEST"), ("2020-10-26", 154, "EET"), ("2021-03-29", 217, "EEST"), ("2021-11-01", 147, "EET"), ("2022-03-28", 217, "EEST"), ("2022-10-31", 147, "EET"), ("2023-03-27", 217, "EEST"), ("2023-10-30", 154, "EET"), ("2024-04-01", 210, "EEST"), ("2024-10-28", 154, "EET"), ("2025-03-31", 210, "EEST"), ("2025-10-27", 154, "EET"), ("2026-03-30", 210, "EEST"), ("2026-10-26", 154, "EET"), ("2027-03-29", 217, "EEST"), ("2027-11-01", 147, "EET"), ("2028-03-27", 217, "EEST"), ("2028-10-30", 147, "EET"), ("2029-03-26", 217, "EEST"), ("2029-10-29", 154, "EET"), ("2030-04-01", 210, "EEST"), ("2030-10-28", 154, "EET"), ("2031-03-31", 210, "EEST"), ("2031-10-27", 154, "EET"), ("2032-03-29", 217, "EEST"), ("2032-11-01", 147, "EET"), ("2033-03-28", 217, "EEST"), ("2033-10-31", 147, "EET"), ("2034-03-27", 217, "EEST"), ("2034-10-30", 147, "EET"), ("2035-03-26", 217, "EEST"), ("2035-10-29", 154, "EET"), ("2036-03-31", 210, "EEST"), ("2036-10-27", 154, "EET"), ("2037-03-30", 210, "EEST"), ("2037-10-26", 154, "EET"), ("2038-03-29", 217, "EEST"), ("2038-11-01", 147, "EET"), ("2039-03-28", 217, "EEST"), ("2039-10-31", 147, "EET"), ("2040-03-26", 217, "EEST"), ("2040-10-29", 64, "EET")]),
    ("Europe/Istanbul", &[("2000-01-01", 85, "EET"), ("2000-03-26", 217, "EEST"), ("2000-10-29", 147, "EET"), ("2001-03-25", 217, "EEST"), ("2001-10-28", 154, "EET"), ("2002-03-31", 210, "EEST"), ("2002-10-27", 154, "EET"), ("2003-03-30", 210, "EEST"), ("2003-10-26", 154, "EET"), ("2004-03-28", 217, "EEST"), ("2004-10-31", 147, "EET"), ("2005-03-27", 217, "EEST"), ("2005-10-30", 147, "EET"), ("2006-03-26", 217, "EEST"), ("2006-10-29", 148, "EET"), ("2007-03-26", 217, "EEST"), ("2007-10-29", 154, "EET"), ("2008-03-31", 210, "EEST"), ("2008-10-27", 154, "EET"), ("2009-03-30", 210, "EEST"), ("2009-10-26", 154, "EET"), ("2010-03-29", 217, "EEST"), ("2010-11-01", 148, "EET"), ("2011-03-29", 216, "EEST"), ("2011-10-31", 147, "EET"), ("2012-03-26", 217, "EEST"), ("2012-10-29", 154, "EET"), ("2013-04-01", 210, "EEST"), ("2013-10-28", 155, "EET"), ("2014-04-01", 209, "EEST"), ("2014-10-27", 154, "EET"), ("2015-03-30", 224, "EEST"), ("2015-11-09", 140, "EET"), ("2016-03-28", 163, "EEST"), ("2016-09-07", 8882, "GMT+3")]),
    ("Europe/Kaliningrad", &[("2000-01-01", 85, "EET"), ("2000-03-26", 217, "EEST"), ("2000-10-29", 147, "EET"), ("2001-03-25", 217, "EEST"), ("2001-10-28", 154, "EET"), ("2002-03-31", 210, "EEST"), ("2002-10-27", 154, "EET"), ("2003-03-30", 210, "EEST"), ("2003-10-26", 154, "EET"), ("2004-03-28", 217, "EEST"), ("2004-10-31", 147, "EET"), ("2005-03-27", 217, "EEST"), ("2005-10-30", 147, "EET"), ("2006-03-26", 217, "EEST"), ("2006-10-29", 147, "EET"), ("2007-03-25", 217, "EEST"), ("2007-10-28", 154, "EET"), ("2008-03-30", 210, "EEST"), ("2008-10-26", 154, "EET"), ("2009-03-29", 210, "EEST"), ("2009-10-25", 154, "EET"), ("2010-03-28", 217, "EEST"), ("2010-10-31", 147, "EET"), ("2011-03-27", 1309, "GMT+3"), ("2014-10-26", 9564, "EET")]),
    ("Europe/Minsk", &[("2000-01-01", 85, "EET"), ("2000-03-26", 217, "EEST"), ("2000-10-29", 147, "EET"), ("2001-03-25", 217, "EEST"), ("2001-10-28", 154, "EET"), ("2002-03-31", 210, "EEST"), ("2002-10-27", 154, "EET"), ("2003-03-30", 210, "EEST"), ("2003-10-26", 154, "EET"), ("2004-03-28", 217, "EEST"), ("2004-10-31", 147, "EET"), ("2005-03-27", 217, "EEST"), ("2005-10-30", 147, "EET"), ("2006-03-26", 217, "EEST"), ("2006-10-29", 147, "EET"), ("2007-03-25", 217, "EEST"), ("2007-10-28", 154, "EET"), ("2008-03-30", 210, "EEST"), ("2008-10-26", 154, "EET"), ("2009-03-29", 210, "EEST"), ("2009-10-25", 154, "EET"), ("2010-03-28", 217, "EEST"), ("2010-10-31", 147, "EET"), ("2011-03-27", 10873, "GMT+3")]),
    ("Europe/Simferopol", &[("2000-01-01", 86, "EET"), ("2000-03-27", 217, "EEST"), ("2000-10-30", 147, "EET"), ("2001-03-26", 217, "EEST"), ("2001-10-29", 154, "EET"), ("2002-04-01", 210, "EEST"), ("2002-10-28", 154, "EET"), ("2003-03-31", 210, "EEST"), ("2003-10-27", 154, "EET"), ("2004-03-29", 217, "EEST"), ("2004-11-01", 147, "EET"), ("2005-03-28", 217, "EEST"), ("2005-10-31", 147, "EET"), ("2006-03-27", 217, "EEST"), ("2006-10-30", 147, "EET"), ("2007-03-26", 217, "EEST"), ("2007-10-29", 154, "EET"), ("2008-03-31", 210, "EEST"), ("2008-10-27", 154, "EET"), ("2009-03-30", 210, "EEST"), ("2009-10-26", 154, "EET"), ("2010-03-29", 217, "EEST"), ("2010-11-01", 147, "EET"), ("2011-03-28", 217, "EEST"), ("2011-10-31", 147, "EET"), ("2012-03-26", 217, "EEST"), ("2012-10-29", 154, "EET"), ("2013-04-01", 210, "EEST"), ("2013-10-28", 153, "EET"), ("2014-03-30", 210, "GMT+4"), ("2014-10-26", 9564, "GMT+3")]),
    ];
    #[rustfmt::skip]
    const MIXED_MACOS: Runs = &[
    ("Africa/Casablanca", &[("2000-01-01", 3074, "WET"), ("2008-06-01", 92, "WEST"), ("2008-09-01", 273, "WET"), ("2009-06-01", 81, "WEST"), ("2009-08-21", 254, "WET"), ("2010-05-02", 98, "WEST"), ("2010-08-08", 238, "WET"), ("2011-04-03", 119, "WEST"), ("2011-07-31", 274, "WET"), ("2012-04-30", 82, "WEST"), ("2012-07-21", 31, "WET"), ("2012-08-21", 41, "WEST"), ("2012-10-01", 210, "WET"), ("2013-04-29", 70, "WEST"), ("2013-07-08", 34, "WET"), ("2013-08-11", 78, "WEST"), ("2013-10-28", 154, "WET"), ("2014-03-31", 90, "WEST"), ("2014-06-29", 35, "WET"), ("2014-08-03", 85, "WEST"), ("2014-10-27", 154, "WET"), ("2015-03-30", 77, "WEST"), ("2015-06-15", 35, "WET"), ("2015-07-20", 98, "WEST"), ("2015-10-26", 154, "WET"), ("2016-03-28", 70, "WEST"), ("2016-06-06", 35, "WET"), ("2016-07-11", 112, "WEST"), ("2016-10-31", 147, "WET"), ("2017-03-27", 56, "WEST"), ("2017-05-22", 42, "WET"), ("2017-07-03", 119, "WEST"), ("2017-10-30", 147, "WET"), ("2018-03-26", 49, "WEST"), ("2018-05-14", 35, "WET"), ("2018-06-18", 133, "WEST"), ("2018-10-29", 189, "GMT+1"), ("2019-05-06", 35, "GMT+0"), ("2019-06-10", 315, "GMT+1"), ("2020-04-20", 42, "GMT+0"), ("2020-06-01", 315, "GMT+1"), ("2021-04-12", 35, "GMT+0"), ("2021-05-17", 315, "GMT+1"), ("2022-03-28", 42, "GMT+0"), ("2022-05-09", 315, "GMT+1"), ("2023-03-20", 35, "GMT+0"), ("2023-04-24", 322, "GMT+1"), ("2024-03-11", 35, "GMT+0"), ("2024-04-15", 315, "GMT+1"), ("2025-02-24", 42, "GMT+0"), ("2025-04-07", 315, "GMT+1"), ("2026-02-16", 35, "GMT+0"), ("2026-03-23", 182, "GMT+1"), ("2026-09-21", 5216, "WET")]),
    ("Africa/El_Aaiun", &[("2000-01-01", 3074, "WET"), ("2008-06-01", 92, "WEST"), ("2008-09-01", 273, "WET"), ("2009-06-01", 81, "WEST"), ("2009-08-21", 254, "WET"), ("2010-05-02", 98, "WEST"), ("2010-08-08", 238, "WET"), ("2011-04-03", 119, "WEST"), ("2011-07-31", 274, "WET"), ("2012-04-30", 82, "WEST"), ("2012-07-21", 31, "WET"), ("2012-08-21", 41, "WEST"), ("2012-10-01", 210, "WET"), ("2013-04-29", 70, "WEST"), ("2013-07-08", 34, "WET"), ("2013-08-11", 78, "WEST"), ("2013-10-28", 154, "WET"), ("2014-03-31", 90, "WEST"), ("2014-06-29", 35, "WET"), ("2014-08-03", 85, "WEST"), ("2014-10-27", 154, "WET"), ("2015-03-30", 77, "WEST"), ("2015-06-15", 35, "WET"), ("2015-07-20", 98, "WEST"), ("2015-10-26", 154, "WET"), ("2016-03-28", 70, "WEST"), ("2016-06-06", 35, "WET"), ("2016-07-11", 112, "WEST"), ("2016-10-31", 147, "WET"), ("2017-03-27", 56, "WEST"), ("2017-05-22", 42, "WET"), ("2017-07-03", 119, "WEST"), ("2017-10-30", 147, "WET"), ("2018-03-26", 49, "WEST"), ("2018-05-14", 35, "WET"), ("2018-06-18", 133, "WEST"), ("2018-10-29", 189, "GMT+1"), ("2019-05-06", 35, "GMT+0"), ("2019-06-10", 315, "GMT+1"), ("2020-04-20", 42, "GMT+0"), ("2020-06-01", 315, "GMT+1"), ("2021-04-12", 35, "GMT+0"), ("2021-05-17", 315, "GMT+1"), ("2022-03-28", 42, "GMT+0"), ("2022-05-09", 315, "GMT+1"), ("2023-03-20", 35, "GMT+0"), ("2023-04-24", 322, "GMT+1"), ("2024-03-11", 35, "GMT+0"), ("2024-04-15", 315, "GMT+1"), ("2025-02-24", 42, "GMT+0"), ("2025-04-07", 315, "GMT+1"), ("2026-02-16", 35, "GMT+0"), ("2026-03-23", 182, "GMT+1"), ("2026-09-21", 5216, "WET")]),
    ("Africa/Tripoli", &[("2000-01-01", 4697, "EET"), ("2012-11-10", 139, "CET"), ("2013-03-29", 210, "CEST"), ("2013-10-25", 9930, "EET")]),
    ("Asia/Amman", &[("2000-01-01", 89, "EET"), ("2000-03-30", 183, "EEST"), ("2000-09-29", 181, "EET"), ("2001-03-29", 183, "EEST"), ("2001-09-28", 182, "EET"), ("2002-03-29", 182, "EEST"), ("2002-09-27", 182, "EET"), ("2003-03-28", 210, "EEST"), ("2003-10-24", 154, "EET"), ("2004-03-26", 203, "EEST"), ("2004-10-15", 168, "EET"), ("2005-04-01", 182, "EEST"), ("2005-09-30", 182, "EET"), ("2006-03-31", 210, "EEST"), ("2006-10-27", 154, "EET"), ("2007-03-30", 210, "EEST"), ("2007-10-26", 154, "EET"), ("2008-03-28", 217, "EEST"), ("2008-10-31", 147, "EET"), ("2009-03-27", 217, "EEST"), ("2009-10-30", 147, "EET"), ("2010-03-26", 217, "EEST"), ("2010-10-29", 154, "EET"), ("2011-04-01", 210, "EEST"), ("2011-10-28", 154, "EET"), ("2012-03-30", 630, "EEST"), ("2013-12-20", 98, "EET"), ("2014-03-28", 217, "EEST"), ("2014-10-31", 147, "EET"), ("2015-03-27", 217, "EEST"), ("2015-10-30", 154, "EET"), ("2016-04-01", 210, "EEST"), ("2016-10-28", 154, "EET"), ("2017-03-31", 210, "EEST"), ("2017-10-27", 154, "EET"), ("2018-03-30", 210, "EEST"), ("2018-10-26", 154, "EET"), ("2019-03-29", 210, "EEST"), ("2019-10-25", 154, "EET"), ("2020-03-27", 217, "EEST"), ("2020-10-30", 147, "EET"), ("2021-03-26", 217, "EEST"), ("2021-10-29", 119, "EET"), ("2022-02-25", 245, "EEST"), ("2022-10-28", 6640, "GMT+3")]),
    ("Asia/Damascus", &[("2000-01-01", 91, "EET"), ("2000-04-01", 183, "EEST"), ("2000-10-01", 182, "EET"), ("2001-04-01", 183, "EEST"), ("2001-10-01", 182, "EET"), ("2002-04-01", 183, "EEST"), ("2002-10-01", 182, "EET"), ("2003-04-01", 183, "EEST"), ("2003-10-01", 183, "EET"), ("2004-04-01", 183, "EEST"), ("2004-10-01", 182, "EET"), ("2005-04-01", 183, "EEST"), ("2005-10-01", 182, "EET"), ("2006-04-01", 174, "EEST"), ("2006-09-22", 189, "EET"), ("2007-03-30", 217, "EEST"), ("2007-11-02", 154, "EET"), ("2008-04-04", 211, "EEST"), ("2008-11-01", 146, "EET"), ("2009-03-27", 217, "EEST"), ("2009-10-30", 154, "EET"), ("2010-04-02", 210, "EEST"), ("2010-10-29", 154, "EET"), ("2011-04-01", 210, "EEST"), ("2011-10-28", 154, "EET"), ("2012-03-30", 210, "EEST"), ("2012-10-26", 154, "EET"), ("2013-03-29", 210, "EEST"), ("2013-10-25", 154, "EET"), ("2014-03-28", 217, "EEST"), ("2014-10-31", 147, "EET"), ("2015-03-27", 217, "EEST"), ("2015-10-30", 147, "EET"), ("2016-03-25", 217, "EEST"), ("2016-10-28", 154, "EET"), ("2017-03-31", 210, "EEST"), ("2017-10-27", 154, "EET"), ("2018-03-30", 210, "EEST"), ("2018-10-26", 154, "EET"), ("2019-03-29", 210, "EEST"), ("2019-10-25", 154, "EET"), ("2020-03-27", 217, "EEST"), ("2020-10-30", 147, "EET"), ("2021-03-26", 217, "EEST"), ("2021-10-29", 147, "EET"), ("2022-03-25", 217, "EEST"), ("2022-10-28", 6640, "GMT+3")]),
    ("Asia/Famagusta", &[("2000-01-01", 86, "EET"), ("2000-03-27", 217, "EEST"), ("2000-10-30", 147, "EET"), ("2001-03-26", 217, "EEST"), ("2001-10-29", 154, "EET"), ("2002-04-01", 210, "EEST"), ("2002-10-28", 154, "EET"), ("2003-03-31", 210, "EEST"), ("2003-10-27", 154, "EET"), ("2004-03-29", 217, "EEST"), ("2004-11-01", 147, "EET"), ("2005-03-28", 217, "EEST"), ("2005-10-31", 147, "EET"), ("2006-03-27", 217, "EEST"), ("2006-10-30", 147, "EET"), ("2007-03-26", 217, "EEST"), ("2007-10-29", 154, "EET"), ("2008-03-31", 210, "EEST"), ("2008-10-27", 154, "EET"), ("2009-03-30", 210, "EEST"), ("2009-10-26", 154, "EET"), ("2010-03-29", 217, "EEST"), ("2010-11-01", 147, "EET"), ("2011-03-28", 217, "EEST"), ("2011-10-31", 147, "EET"), ("2012-03-26", 217, "EEST"), ("2012-10-29", 154, "EET"), ("2013-04-01", 210, "EEST"), ("2013-10-28", 154, "EET"), ("2014-03-31", 210, "EEST"), ("2014-10-27", 154, "EET"), ("2015-03-30", 210, "EEST"), ("2015-10-26", 154, "EET"), ("2016-03-28", 164, "EEST"), ("2016-09-08", 417, "GMT+3"), ("2017-10-30", 147, "EET"), ("2018-03-26", 217, "EEST"), ("2018-10-29", 154, "EET"), ("2019-04-01", 210, "EEST"), ("2019-10-28", 154, "EET"), ("2020-03-30", 210, "EEST"), ("2020-10-26", 154, "EET"), ("2021-03-29", 217, "EEST"), ("2021-11-01", 147, "EET"), ("2022-03-28", 217, "EEST"), ("2022-10-31", 147, "EET"), ("2023-03-27", 217, "EEST"), ("2023-10-30", 154, "EET"), ("2024-04-01", 210, "EEST"), ("2024-10-28", 154, "EET"), ("2025-03-31", 210, "EEST"), ("2025-10-27", 154, "EET"), ("2026-03-30", 210, "EEST"), ("2026-10-26", 154, "EET"), ("2027-03-29", 217, "EEST"), ("2027-11-01", 147, "EET"), ("2028-03-27", 217, "EEST"), ("2028-10-30", 147, "EET"), ("2029-03-26", 217, "EEST"), ("2029-10-29", 154, "EET"), ("2030-04-01", 210, "EEST"), ("2030-10-28", 154, "EET"), ("2031-03-31", 210, "EEST"), ("2031-10-27", 154, "EET"), ("2032-03-29", 217, "EEST"), ("2032-11-01", 147, "EET"), ("2033-03-28", 217, "EEST"), ("2033-10-31", 147, "EET"), ("2034-03-27", 217, "EEST"), ("2034-10-30", 147, "EET"), ("2035-03-26", 217, "EEST"), ("2035-10-29", 154, "EET"), ("2036-03-31", 210, "EEST"), ("2036-10-27", 154, "EET"), ("2037-03-30", 210, "EEST"), ("2037-10-26", 154, "EET"), ("2038-03-29", 217, "EEST"), ("2038-11-01", 147, "EET"), ("2039-03-28", 217, "EEST"), ("2039-10-31", 147, "EET"), ("2040-03-26", 217, "EEST"), ("2040-10-29", 64, "EET")]),
    ("Europe/Istanbul", &[("2000-01-01", 85, "EET"), ("2000-03-26", 217, "EEST"), ("2000-10-29", 147, "EET"), ("2001-03-25", 217, "EEST"), ("2001-10-28", 154, "EET"), ("2002-03-31", 210, "EEST"), ("2002-10-27", 154, "EET"), ("2003-03-30", 210, "EEST"), ("2003-10-26", 154, "EET"), ("2004-03-28", 217, "EEST"), ("2004-10-31", 147, "EET"), ("2005-03-27", 217, "EEST"), ("2005-10-30", 147, "EET"), ("2006-03-26", 217, "EEST"), ("2006-10-29", 148, "EET"), ("2007-03-26", 217, "EEST"), ("2007-10-29", 154, "EET"), ("2008-03-31", 210, "EEST"), ("2008-10-27", 154, "EET"), ("2009-03-30", 210, "EEST"), ("2009-10-26", 154, "EET"), ("2010-03-29", 217, "EEST"), ("2010-11-01", 148, "EET"), ("2011-03-29", 216, "EEST"), ("2011-10-31", 147, "EET"), ("2012-03-26", 217, "EEST"), ("2012-10-29", 154, "EET"), ("2013-04-01", 210, "EEST"), ("2013-10-28", 155, "EET"), ("2014-04-01", 209, "EEST"), ("2014-10-27", 154, "EET"), ("2015-03-30", 224, "EEST"), ("2015-11-09", 140, "EET"), ("2016-03-28", 163, "EEST"), ("2016-09-07", 8882, "GMT+3")]),
    ("Europe/Kaliningrad", &[("2000-01-01", 85, "EET"), ("2000-03-26", 217, "EEST"), ("2000-10-29", 147, "EET"), ("2001-03-25", 217, "EEST"), ("2001-10-28", 154, "EET"), ("2002-03-31", 210, "EEST"), ("2002-10-27", 154, "EET"), ("2003-03-30", 210, "EEST"), ("2003-10-26", 154, "EET"), ("2004-03-28", 217, "EEST"), ("2004-10-31", 147, "EET"), ("2005-03-27", 217, "EEST"), ("2005-10-30", 147, "EET"), ("2006-03-26", 217, "EEST"), ("2006-10-29", 147, "EET"), ("2007-03-25", 217, "EEST"), ("2007-10-28", 154, "EET"), ("2008-03-30", 210, "EEST"), ("2008-10-26", 154, "EET"), ("2009-03-29", 210, "EEST"), ("2009-10-25", 154, "EET"), ("2010-03-28", 217, "EEST"), ("2010-10-31", 147, "EET"), ("2011-03-27", 1309, "GMT+3"), ("2014-10-26", 9564, "EET")]),
    ("Europe/Minsk", &[("2000-01-01", 85, "EET"), ("2000-03-26", 217, "EEST"), ("2000-10-29", 147, "EET"), ("2001-03-25", 217, "EEST"), ("2001-10-28", 154, "EET"), ("2002-03-31", 210, "EEST"), ("2002-10-27", 154, "EET"), ("2003-03-30", 210, "EEST"), ("2003-10-26", 154, "EET"), ("2004-03-28", 217, "EEST"), ("2004-10-31", 147, "EET"), ("2005-03-27", 217, "EEST"), ("2005-10-30", 147, "EET"), ("2006-03-26", 217, "EEST"), ("2006-10-29", 147, "EET"), ("2007-03-25", 217, "EEST"), ("2007-10-28", 154, "EET"), ("2008-03-30", 210, "EEST"), ("2008-10-26", 154, "EET"), ("2009-03-29", 210, "EEST"), ("2009-10-25", 154, "EET"), ("2010-03-28", 217, "EEST"), ("2010-10-31", 147, "EET"), ("2011-03-27", 10873, "GMT+3")]),
    ("Europe/Simferopol", &[("2000-01-01", 86, "EET"), ("2000-03-27", 217, "EEST"), ("2000-10-30", 147, "EET"), ("2001-03-26", 217, "EEST"), ("2001-10-29", 154, "EET"), ("2002-04-01", 210, "EEST"), ("2002-10-28", 154, "EET"), ("2003-03-31", 210, "EEST"), ("2003-10-27", 154, "EET"), ("2004-03-29", 217, "EEST"), ("2004-11-01", 147, "EET"), ("2005-03-28", 217, "EEST"), ("2005-10-31", 147, "EET"), ("2006-03-27", 217, "EEST"), ("2006-10-30", 147, "EET"), ("2007-03-26", 217, "EEST"), ("2007-10-29", 154, "EET"), ("2008-03-31", 210, "EEST"), ("2008-10-27", 154, "EET"), ("2009-03-30", 210, "EEST"), ("2009-10-26", 154, "EET"), ("2010-03-29", 217, "EEST"), ("2010-11-01", 147, "EET"), ("2011-03-28", 217, "EEST"), ("2011-10-31", 147, "EET"), ("2012-03-26", 217, "EEST"), ("2012-10-29", 154, "EET"), ("2013-04-01", 210, "EEST"), ("2013-10-28", 153, "EET"), ("2014-03-30", 210, "GMT+4"), ("2014-10-26", 9564, "GMT+3")]),
    ];

    #[test]
    fn short_names() {
        assert_eq!(gmt(32400), "GMT+9");
        assert_eq!(gmt(-16200), "GMT-4:30");
        assert_eq!(gmt(0), "GMT");
        assert_eq!(gmt(-2670), "GMT-0:44:30");
        assert_eq!(gmt(33539), "GMT+9:18:59");
        assert_eq!((linux::FROM_MS, linux::TO_MS), (macos::FROM_MS, macos::TO_MS));
        // Each platform's table, but for the moments in a stretch its bun
        // reads otherwise (tz::READ_DIFFERENTLY): its names, and what bun
        // printed at its SAMPLES.
        type Platform<'a> = (Names<'a>, &'a [i64], &'a [(&'a str, [&'a str; 4])], &'a [(&'a str, &'a str, &'a str)], Runs);
        let platforms: [Platform; 2] = [
            ((&linux::FORMULA, &linux::NAMED), &linux::SAMPLES, &linux::STAMPS, tz::READ_DIFFERENTLY_ICU, MIXED_LINUX),
            ((&macos::FORMULA, &macos::NAMED), &macos::SAMPLES, &macos::STAMPS, tz::READ_DIFFERENTLY_MACOS, MIXED_MACOS),
        ];
        for (names, samples, stamps, listed, mixed) in platforms {
            assert!(names.0.windows(2).all(|w| w[0] < w[1]));
            assert!(names.1.windows(2).all(|w| w[0].0 < w[1].0));
            let mut differ = Vec::new();
            for (zone, stamps) in stamps {
                for (t, want) in samples.iter().zip(stamps) {
                    if tz::listed_in(listed, zone, *t) {
                        continue;
                    }
                    if sv_se_in(names, zone, *t) != *want {
                        differ.push((zone, t, want, sv_se_in(names, zone, *t)));
                    }
                }
            }
            assert_eq!(differ, vec![], "zones where jiff's offsets or the names are not bun's");
            // The zones the tables leave out, as bun 1.4.4 printed them
            // (MIXED_*); the stretches its data reads otherwise aside.
            for (zone, runs) in mixed {
                for (from, days, want) in *runs {
                    let start = format!("{from}T00:00:00Z").parse::<jiff::Timestamp>().unwrap().as_millisecond();
                    for day in [0, days / 2, days - 1] {
                        let t = start + i64::from(day) * 86_400_000;
                        if tz::listed_in(listed, zone, t) {
                            continue;
                        }
                        let got = sv_se_in(names, zone, t);
                        assert!(got.ends_with(&format!(" {want}")), "{zone} at {from} + {day} days: {got}, bun {want}");
                    }
                }
            }
        }
        // Apple's ICU says `GMT+0` in London's winter, where bun's own says `GMT`.
        let london = 1_768_478_407_000;
        assert_eq!(sv_se_in((&linux::FORMULA, &linux::NAMED), "Europe/London", london), "2026-01-15 12:00:07 GMT");
        assert_eq!(sv_se_in((&macos::FORMULA, &macos::NAMED), "Europe/London", london), "2026-01-15 12:00:07 GMT+0");
        // Outside 2000-2040, as bun 1.4.4 prints them.
        let names = (&linux::FORMULA[..], &linux::NAMED[..]);
        assert_eq!(sv_se_in(names, "Asia/Tokyo", 8_640_000_000_000_000), "275760-09-13 09:00:00 GMT+9");
        assert_eq!(sv_se_in(names, "Asia/Tokyo", -8_640_000_000_000_000), "271822-04-20 09:18:59 GMT+9:18:59");
        assert_eq!(sv_se_in(names, "Asia/Tokyo", 253_402_300_800_000), "10000-01-01 09:00:00 GMT+9");
        assert_eq!(sv_se_in(names, "Asia/Tokyo", -2_000_000_000_000), "1906-08-17 05:26:40 GMT+9");
        assert_eq!(sv_se_in(names, "Africa/Monrovia", 0), "1969-12-31 23:15:30 GMT-0:44:30");
        assert_eq!(sv_se_in(names, "Europe/Berlin", 2_540_246_400_000), "2050-07-01 02:00:00 CEST");
        assert_eq!(sv_se_in(names, "Europe/Berlin", -2_508_883_200_000), "1890-07-01 00:53:28 GMT+0:53:28");
        assert_eq!(sv_se_in(names, "America/New_York", 8_640_000_000_000_000), "275760-09-12 20:00:00 GMT-4");
        assert_eq!(sv_se_in(names, "Europe/Istanbul", 646_790_400_000), "1990-07-01 03:00:00 EEST");
        assert_eq!(sv_se_in(names, "Europe/Istanbul", 2_540_246_400_000), "2050-07-01 03:00:00 GMT+3");
    }
}
