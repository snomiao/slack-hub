//! ts/quietHours.ts: the clock line every confirm gate prints, and the
//! QUIET HOURS warning under it.
//!
//! The TypeScript formats with `Intl.DateTimeFormat("en-GB", …)`, which
//! accepts a time zone name without regard to ASCII case, the tz database's
//! links, and UTC offsets (`+09:00`, `-0500`, `+09`), and throws on anything
//! else — and then no line is printed at all. Which names bun accepts is
//! rs/src/quiet_zones.rs (written by rs/quiet.gen.mjs from bun; on macOS,
//! where bun uses Apple's ICU, rs/src/quiet_zones_macos.rs); the time in a
//! zone comes from jiff's copy of the tz database, which `cargo test` checks
//! against the clock bun printed for every zone, on either platform.

use crate::config::HandBack;
use crate::js;
#[cfg(target_os = "macos")]
use crate::quiet_zones_macos::ZONES;
#[cfg(not(target_os = "macos"))]
use crate::quiet_zones::ZONES;
use jiff::tz::{Offset, TimeZone};

/// A zone as `Intl` takes it, or `None` when it throws.
fn zone(name: &str) -> Option<TimeZone> {
    zone_in(&ZONES, name)
}

/// The same, for one platform's table of names.
fn zone_in(zones: &[(&str, &str)], name: &str) -> Option<TimeZone> {
    if let Some(off) = utc_offset(name) {
        return Some(TimeZone::fixed(Offset::from_seconds(off).ok()?));
    }
    if !name.is_ascii() {
        return None;
    }
    let key = name.to_ascii_lowercase();
    let at = zones.binary_search_by(|(k, _)| (*k).cmp(key.as_str())).ok()?;
    TimeZone::get(zones[at].1).ok()
}

/// ECMA-402's UTC offset time zone: `±HH`, `±HHMM` or `±HH:MM`, HH below 24,
/// MM below 60 (measured on bun: `+9`, `+24:00`, `+09:60`, `−09:00` with
/// U+2212 and `+09:00:00` throw). In seconds east of UTC.
fn utc_offset(name: &str) -> Option<i32> {
    let b = name.as_bytes();
    let sign = match b.first()? {
        b'+' => 1,
        b'-' => -1,
        _ => return None,
    };
    let digits = |s: &[u8]| -> Option<i32> { (s.len() == 2 && s.iter().all(u8::is_ascii_digit)).then(|| i32::from(s[0] - b'0') * 10 + i32::from(s[1] - b'0')) };
    let (h, m) = match b.len() {
        3 => (digits(&b[1..3])?, 0),
        5 => (digits(&b[1..3])?, digits(&b[3..5])?),
        6 if b[3] == b':' => (digits(&b[1..3])?, digits(&b[4..6])?),
        _ => return None,
    };
    (h < 24 && m < 60).then_some(sign * (h * 3600 + m * 60))
}

/// `isUsableTz`: does `Intl` accept this zone?
pub fn is_usable_tz(name: &str) -> bool {
    zone(name).is_some()
}

const WEEKDAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];

/// Zones whose rules in jiff's tz database are not those of bun's ICU, on
/// Linux or on macOS (the `cargo test` below finds them): their clock is left
/// to the JavaScript on every platform. Morocco's are the tz databases' guess
/// at its Ramadan changes, and they guess unlike: in October 2026 jiff and
/// Apple's ICU (on the Mac the macOS tables were recorded on) say +00, bun's
/// own ICU +01; and Apple's ICU is the one of whichever macOS bun runs on.
pub const DISAGREE: [&str; 2] = ["Africa/Casablanca", "Africa/El_Aaiun"];

/// `new Intl.DateTimeFormat("en-GB", { timeZone, hour12: false, weekday:
/// "short", year: "numeric", month: "2-digit", day: "2-digit", hour:
/// "2-digit", minute: "2-digit" })`: its `format(now)` and the hour of its
/// `formatToParts`. `Ok(None)` where the TypeScript throws.
pub fn en_gb(name: &str, now_ms: i64) -> Result<Option<(String, u8)>, HandBack> {
    let Some(tz) = zone(name) else { return Ok(None) };
    // Once a write has gone out nothing can be handed back: jiff's answer then.
    if tz.iana_name().is_some_and(|n| DISAGREE.contains(&n)) && !crate::out::wrote() {
        return Err(HandBack);
    }
    Ok(en_gb_in(tz, now_ms))
}

fn en_gb_in(tz: TimeZone, now_ms: i64) -> Option<(String, u8)> {
    let t = jiff::Timestamp::from_millisecond(now_ms).ok()?.to_zoned_datetime(tz);
    let wd = WEEKDAYS[t.weekday().to_monday_zero_offset() as usize];
    let stamp = format!("{wd}, {:02}/{:02}/{}, {:02}:{:02}", t.day(), t.month(), t.year(), t.hour(), t.minute());
    Some((stamp, t.hour() as u8))
}

/// `process.env[key]`.
pub type EnvLookup<'a> = &'a dyn Fn(&str) -> Option<String>;

/// `Number(process.env[key] ?? fallback)`.
fn env_number(env: EnvLookup, key: &str, fallback: f64) -> f64 {
    env(key).map_or(fallback, |v| js::string_to_number(&v))
}

/// The current time, as `new Date()` has it: ms since the epoch.
pub fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

/// ts/quietHours.ts quietHoursNotice(now, recipientTz): one line, or two
/// inside quiet hours; `Ok(None)` when the zone is one `Intl` refuses.
pub fn quiet_hours_notice(env: EnvLookup, now_ms: i64, recipient_tz: Option<&str>) -> Result<Option<String>, HandBack> {
    let fallback = env("SLACK_QUIET_TZ").unwrap_or_else(|| "Asia/Tokyo".into());
    let fallback = fallback.as_str();
    let known = recipient_tz.is_some_and(|r| !r.is_empty() && is_usable_tz(r));
    let tz = if known { recipient_tz.unwrap_or_default() } else { fallback };
    let start = env_number(env, "SLACK_QUIET_START", 23.0);
    let end = env_number(env, "SLACK_QUIET_END", 8.0);
    let Some((stamp, hour)) = en_gb(tz, now_ms)? else { return Ok(None) };
    let hour = f64::from(hour);
    let quiet = if start > end { hour >= start || hour < end } else { hour >= start && hour < end };
    let basis = if known { format!("{tz}, recipient") } else { format!("{tz}, sender — recipient's timezone unknown") };
    let label = format!("🕐 {stamp} ({basis})");
    if !quiet {
        return Ok(Some(label));
    }
    let caveat = if known { "" } else { " Their local time may differ." };
    Ok(Some(format!(
        "{label}\n⚠ QUIET HOURS ({}:00-{}:00) — this will buzz a phone.{caveat} Send only for a production incident; otherwise hold it until morning.",
        js::num_to_string(start),
        js::num_to_string(end)
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{quiet_zones as linux, quiet_zones_macos as macos};

    /// Each platform's names and its clock at SAMPLES.
    type Platform = (&'static [(&'static str, &'static str)], &'static [i64], &'static [(&'static str, [&'static str; 4])]);
    fn platforms() -> [Platform; 2] {
        [(&linux::ZONES, &linux::SAMPLES, &linux::STAMPS), (&macos::ZONES, &macos::SAMPLES, &macos::STAMPS)]
    }

    #[test]
    fn every_zone_prints_as_bun_does() {
        let mut differ: Vec<&str> = Vec::new();
        for (zones, samples, stamps) in platforms() {
            assert!(zones.windows(2).all(|w| w[0].0 < w[1].0));
            for (key, canon) in zones {
                assert!(TimeZone::get(canon).is_ok(), "jiff has no {canon} (for {key})");
            }
            for (name, stamps) in stamps {
                for (t, want) in samples.iter().zip(stamps) {
                    let got = en_gb_in(zone_in(zones, name).unwrap(), *t).map(|s| s.0);
                    if got.as_deref() != Some(want) {
                        differ.push(name);
                    }
                }
            }
        }
        differ.sort_unstable();
        differ.dedup();
        assert_eq!(differ, DISAGREE, "the zones where jiff's rules are not bun's");
        // On the Mac the tables come from, Apple's ICU and jiff agree on Morocco.
        let oct = 1_792_891_800_000; // 2026-10-25T01:30Z
        assert_eq!(en_gb_in(zone_in(&macos::ZONES, "Africa/Casablanca").unwrap(), oct).map(|s| s.0).as_deref(), Some("Sun, 25/10/2026, 01:30"));
        assert_eq!(en_gb("africa/casablanca", 0), Err(HandBack));
    }

    #[test]
    fn names_apples_icu_refuses() {
        let (linux, macos) = (&linux::ZONES[..], &macos::ZONES[..]);
        assert!(zone_in(linux, "EST5EDT").is_some());
        assert!(zone_in(macos, "EST5EDT").is_none());
        assert!(zone_in(macos, "est5edt").is_none());
        assert!(zone_in(macos, "America/New_York").is_some());
        assert!(zone_in(macos, "asia/calcutta").is_some());
        assert_eq!(is_usable_tz("CST6CDT"), !cfg!(target_os = "macos"));
    }

    #[test]
    fn names_and_offsets_as_intl_takes_them() {
        let t = 1_767_225_600_000; // 2026-01-01T00:00Z
        let at = |n: &str| en_gb(n, t).unwrap().map(|s| s.0);
        assert_eq!(at("asia/tokyo").as_deref(), Some("Thu, 01/01/2026, 09:00"));
        assert_eq!(at("ASIA/TOKYO").as_deref(), Some("Thu, 01/01/2026, 09:00"));
        assert_eq!(at("Etc/GMT+9").as_deref(), Some("Wed, 31/12/2025, 15:00"));
        assert_eq!(at("US/Pacific").as_deref(), Some("Wed, 31/12/2025, 16:00"));
        assert_eq!(at("+0900").as_deref(), Some("Thu, 01/01/2026, 09:00"));
        assert_eq!(at("-23:59").as_deref(), Some("Wed, 31/12/2025, 00:01"));
        assert_eq!(at("+09:30").as_deref(), Some("Thu, 01/01/2026, 09:30"));
        assert_eq!(at("-00:00").as_deref(), Some("Thu, 01/01/2026, 00:00"));
        assert_eq!(at("+00").as_deref(), Some("Thu, 01/01/2026, 00:00"));
        for bad in [
            "PST", "JST", "Invalid/Zone", "", "SystemV/AST4", "Z", "Factory", "posixrules", "localtime", "Etc/Unknown", "+9", "+09:0", "+24:00",
            "\u{2212}09:00", "+09:00:00", "+09:60", "+25", "+09:00 ", " +09:00", "+09:5", "+099", "+0:00", "Asia/Tokyo ", "Asia//Tokyo", "Etc/GMT+15",
            "Asia/Tokyo\n", "Asia/Tōkyō",
        ] {
            assert_eq!(at(bad), None, "{bad:?}");
        }
        assert_eq!(en_gb("Asia/Tokyo", 1_764_774_300_000).unwrap().map(|s| s.1), Some(0)); // 00:05 JST
    }
}
