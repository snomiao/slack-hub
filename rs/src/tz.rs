//! The local time zone: its name, and the local clock.
//!
//! `Intl.DateTimeFormat().resolvedOptions().timeZone` is the zone as bun
//! names it. bun reads TZ when it starts and gives ICU's canonical name
//! (`Asia/Calcutta` → `Asia/Kolkata`, `Etc/UTC` → `UTC`), or, without TZ, the
//! zone /etc/localtime links to. rs/src/tznames.rs holds bun's answer for
//! every name it was asked about (rs/tz.gen.mjs); anything else is handed
//! back. bun on macOS answers from Apple's ICU, which keeps the older names
//! (`Asia/Calcutta`, `Europe/Kiev`) and knows no `EST5EDT`: there the table
//! is rs/src/tznames_macos.rs, recorded on a Mac, and without TZ the zone is
//! handed back.
//!
//! bun on Windows brings the ICU it brings on Linux (bun.exe embeds the same
//! icudt78l), so TZ is named from rs/src/tznames.rs there too. Without TZ,
//! ICU asks Windows for its time zone and the user's home region and maps the
//! two with its windowsZones table: rs/src/winzones.rs, which
//! [`windows_zone`] reads as ICU does.
//!
//! `new Date(ms)`'s local getters (`getFullYear`, `getHours`, …) are
//! answered from chrono's local zone, where it is the one bun uses
//! ([`check_local_clock`]) and for 1970–2099 ([`local_time`]). On Windows
//! chrono's local zone is Windows' own (it reads no TZ, and takes its rules
//! from the registry): there the clock is jiff's tz database, in the zone bun
//! names, as rs/src/schedule.rs and rs/src/quiet.rs already use it.

use crate::config::{Config, HandBack};
#[cfg(target_os = "macos")]
use crate::tznames_macos::LOCAL_ZONE;
#[cfg(not(target_os = "macos"))]
use crate::tznames::LOCAL_ZONE;
#[cfg(any(test, windows))]
use crate::winzones::WINDOWS_ZONES;
use chrono::{Datelike, TimeZone, Timelike};

fn canonical(name: &str) -> Option<&'static str> {
    canonical_in(&LOCAL_ZONE, name)
}

fn canonical_in(table: &[(&str, &'static str)], name: &str) -> Option<&'static str> {
    let at = table.binary_search_by(|(n, _)| (*n).cmp(name)).ok()?;
    Some(table[at].1)
}

/// The local zone's name, as the TypeScript's `Intl` gives it.
pub fn local_zone(cfg: &Config) -> Result<&'static str, HandBack> {
    if cfg.start_env.get("TZDIR").is_some() {
        return Err(HandBack);
    }
    let start = cfg.start_env.get("TZ");
    // TZ from a dotenv file is set while bun runs, which bun reads otherwise.
    if cfg.env.get("TZ") != start {
        return Err(HandBack);
    }
    match start {
        Some(tz) => canonical(tz).ok_or(HandBack),
        None => system_zone(),
    }
}

/// The zone bun's ICU finds without TZ, as bun names it.
fn system_zone() -> Result<&'static str, HandBack> {
    #[cfg(windows)]
    let name = win::system_zone().ok_or(HandBack)?;
    #[cfg(not(windows))]
    let name = {
        // ICU on Linux: the link /etc/localtime, after its first "/zoneinfo/".
        if !cfg!(target_os = "linux") {
            return Err(HandBack);
        }
        let target = std::fs::read_link("/etc/localtime").map_err(|_| HandBack)?;
        let target = target.to_str().ok_or(HandBack)?;
        let at = target.find("/zoneinfo/").ok_or(HandBack)?;
        target[at + "/zoneinfo/".len()..].to_string()
    };
    canonical(&name).ok_or(HandBack)
}

/// What GetDynamicTimeZoneInformation says, as far as ICU reads it.
#[cfg(any(test, windows))]
struct WindowsZoneInfo<'a> {
    /// `TimeZoneKeyName`: the zone's registry key (`Tokyo Standard Time`);
    /// empty over some remote desktop sessions.
    key: &'a str,
    /// `Bias`: minutes west of UTC (UTC+09:00 is -540).
    bias: i32,
    /// `DynamicDaylightTimeDisabled`.
    dst_disabled: bool,
    /// `StandardDate` and `DaylightDate`, the SYSTEMTIMEs of the changes.
    standard_date: [u16; 8],
    daylight_date: [u16; 8],
}

/// ICU's uprv_detectWindowsTimeZone (icu4c/source/common/wintz.cpp, ICU 78):
/// the zone Windows' time zone is to ICU, for a user whose home region
/// (GetUserGeoID's ISO 3166 code) is `region`. `None` where ICU finds none,
/// or would search the registry for the zone's localized name.
#[cfg(any(test, windows))]
fn windows_zone(info: &WindowsZoneInfo, region: Option<&str>) -> Option<String> {
    // Daylight saving time turned off in the Control Panel, as the Control
    // Panel tells: a fixed offset, when it is whole hours.
    let no_dates = info.standard_date == [0; 8];
    let off = if info.key.is_empty() { !no_dates } else { no_dates };
    if info.dst_disabled && info.standard_date == info.daylight_date && off {
        if info.bias == 0 {
            return Some("Etc/UTC".into());
        }
        if info.bias % 60 == 0 {
            // Bias has the sign Etc/GMT names have: UTC+03:00 is Etc/GMT-3.
            return Some(format!("Etc/GMT{:+}", info.bias / 60));
        }
    }
    if info.key.is_empty() {
        return None;
    }
    windows_zone_in(&WINDOWS_ZONES, info.key, region).map(str::to_string)
}

/// windowsZones' first zone for the key in `region`, or for `001` (anywhere
/// else). Keys are matched exactly, as ICU looks up a resource.
#[cfg(any(test, windows))]
fn windows_zone_in(table: &[(&str, &str, &'static str)], key: &str, region: Option<&str>) -> Option<&'static str> {
    let row = |region: &str| table.binary_search_by(|(k, r, _)| (*k, *r).cmp(&(key, region))).ok().map(|at| table[at].2);
    region.and_then(row).or_else(|| row("001"))
}

/// The Win32 calls ICU makes for the system's zone, from kernel32.
#[cfg(windows)]
mod win {
    #[repr(C)]
    struct DynamicTimeZoneInformation {
        bias: i32,
        standard_name: [u16; 32],
        standard_date: [u16; 8],
        standard_bias: i32,
        daylight_name: [u16; 32],
        daylight_date: [u16; 8],
        daylight_bias: i32,
        time_zone_key_name: [u16; 128],
        dynamic_daylight_time_disabled: u8,
    }

    const TIME_ZONE_ID_INVALID: u32 = u32::MAX;
    const GEOCLASS_NATION: u32 = 16;
    const GEO_ISO2: u32 = 4;

    #[link(name = "kernel32")]
    extern "system" {
        fn GetDynamicTimeZoneInformation(info: *mut DynamicTimeZoneInformation) -> u32;
        fn GetUserGeoID(geo_class: u32) -> i32;
        fn GetGeoInfoW(location: i32, geo_type: u32, data: *mut u16, len: i32, lang: u16) -> i32;
    }

    /// A NUL-terminated UTF-16 string (all of it without a NUL).
    fn until_nul(units: &[u16]) -> Option<String> {
        let end = units.iter().position(|&u| u == 0).unwrap_or(units.len());
        String::from_utf16(&units[..end]).ok()
    }

    /// The system's zone as bun's ICU finds it: [`super::windows_zone`] of
    /// what Windows says.
    pub fn system_zone() -> Option<String> {
        // SAFETY: all zeros is a valid DYNAMIC_TIME_ZONE_INFORMATION (ICU
        // starts from one too), and the call writes no more than the struct.
        let mut info: DynamicTimeZoneInformation = unsafe { std::mem::zeroed() };
        if unsafe { GetDynamicTimeZoneInformation(&mut info) } == TIME_ZONE_ID_INVALID {
            return None;
        }
        let key = until_nul(&info.time_zone_key_name)?;
        let mut iso2 = [0u16; 3];
        // SAFETY: the buffer has the 3 code units the call is told of.
        let n = unsafe { GetGeoInfoW(GetUserGeoID(GEOCLASS_NATION), GEO_ISO2, iso2.as_mut_ptr(), 3, 0) };
        let region = if n != 0 { until_nul(&iso2) } else { None };
        let zone = super::WindowsZoneInfo {
            key: &key,
            bias: info.bias,
            dst_disabled: info.dynamic_daylight_time_disabled != 0,
            standard_date: info.standard_date,
            daylight_date: info.daylight_date,
        };
        super::windows_zone(&zone, region.as_deref())
    }
}

/// A zone of jiff's tz database by bun's name for it; `HandBack` for one
/// whose rules there are not ICU's ([`crate::quiet::DISAGREE`]).
fn jiff_zone(name: &str) -> Result<jiff::tz::TimeZone, HandBack> {
    if crate::quiet::DISAGREE.contains(&name) {
        return Err(HandBack);
    }
    jiff::tz::TimeZone::get(name).map_err(|_| HandBack)
}

/// The local zone as `Date` uses it, as jiff knows it; `HandBack` for one
/// this binary cannot vouch for.
pub fn local_tz(cfg: &Config) -> Result<jiff::tz::TimeZone, HandBack> {
    jiff_zone(local_zone(cfg)?)
}

/// On Windows, the zone the local clock is read in: TZ as this process has
/// it (which [`check_local_clock`] has found to be the TZ bun reads), else the
/// system's. As chrono's local zone reads TZ on Unix.
fn process_tz() -> Result<jiff::tz::TimeZone, HandBack> {
    let name = match std::env::var("TZ") {
        Ok(tz) => canonical(&tz).ok_or(HandBack)?,
        Err(std::env::VarError::NotPresent) => system_zone()?,
        Err(std::env::VarError::NotUnicode(_)) => return Err(HandBack),
    };
    jiff_zone(name)
}

/// `Date.now()`.
pub fn now_ms() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_millis() as f64)
}

/// What `new Date(ms)`'s local getters give.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LocalTime {
    pub year: i32,
    /// `getMonth()`: 0 is January.
    pub month0: u32,
    pub day: u32,
    /// `getDay()`: 0 is Sunday.
    pub weekday: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
}

/// `new Date(ms)` in the local time zone; `Ok(None)` for an Invalid Date.
/// Only 1970–2099 is answered: older offsets (local mean time and the like)
/// are where the system's tz database and ICU's may disagree.
pub fn local_time(ms: f64) -> Result<Option<LocalTime>, HandBack> {
    if !ms.is_finite() || ms.abs() > 8.64e15 {
        return Ok(None);
    }
    let t = ms.trunc() as i64;
    if !(0..4_102_444_800_000).contains(&t) {
        return Err(HandBack);
    }
    if cfg!(windows) {
        return local_time_in(&process_tz()?, t).map(Some);
    }
    let d = chrono::Local.timestamp_millis_opt(t).single().ok_or(HandBack)?;
    Ok(Some(LocalTime {
        year: d.year(),
        month0: d.month0(),
        day: d.day(),
        weekday: d.weekday().num_days_from_sunday(),
        hour: d.hour(),
        minute: d.minute(),
        second: d.second(),
    }))
}

/// `new Date(t)`'s local getters in a zone of jiff's.
fn local_time_in(tz: &jiff::tz::TimeZone, t: i64) -> Result<LocalTime, HandBack> {
    let d = tz.to_datetime(jiff::Timestamp::from_millisecond(t).map_err(|_| HandBack)?);
    Ok(LocalTime {
        year: i32::from(d.year()),
        month0: d.month() as u32 - 1,
        day: d.day() as u32,
        weekday: d.weekday().to_sunday_zero_offset() as u32,
        hour: d.hour() as u32,
        minute: d.minute() as u32,
        second: d.second() as u32,
    })
}

/// The instant a wall-clock time in the local zone is, the wall clock given
/// as the epoch ms it would be in UTC (`new Date(y, m, d, h, mi, s, ms)`).
/// `HandBack` in a gap or a fold, which JavaScriptCore settles its own way.
/// The caller has checked the local clock ([`check_local_clock`]).
pub fn local_wall_ms(wall: i64) -> Result<f64, HandBack> {
    if cfg!(windows) {
        return wall_ms_in(&process_tz()?, wall);
    }
    let naive = chrono::DateTime::from_timestamp_millis(wall).ok_or(HandBack)?.naive_utc();
    Ok(chrono::Local.from_local_datetime(&naive).single().ok_or(HandBack)?.timestamp_millis() as f64)
}

/// [`local_wall_ms`] in a zone of jiff's.
fn wall_ms_in(tz: &jiff::tz::TimeZone, wall: i64) -> Result<f64, HandBack> {
    let civil = jiff::tz::TimeZone::UTC.to_datetime(jiff::Timestamp::from_millisecond(wall).map_err(|_| HandBack)?);
    Ok(tz.to_ambiguous_timestamp(civil).unambiguous().map_err(|_| HandBack)?.as_millisecond() as f64)
}

/// Whether the local zone bun would use is the one this binary's clock
/// reads: TZ unset (the system's), `UTC`, or a zone name with a tz database
/// file. bun treats any other TZ (POSIX rules like `EST5EDT`, an unknown
/// name, an empty value) as UTC where chrono would not, and TZ set from a
/// dotenv file reaches bun but not chrono. On Windows the clock is jiff's
/// ([`local_time`]), in the zone [`local_zone`] names.
pub fn check_local_clock(cfg: &Config) -> Result<(), HandBack> {
    let start = cfg.start_env.get("TZ");
    if cfg.env.get("TZ") != start || cfg.start_env.get("TZDIR").is_some() {
        return Err(HandBack);
    }
    if cfg!(windows) {
        return local_tz(cfg).map(drop);
    }
    let Some(tz) = start else { return Ok(()) };
    if tz == "UTC" {
        return Ok(());
    }
    let name_ok = tz.contains('/')
        && !tz.starts_with('/')
        && !tz.split('/').any(|p| p.is_empty() || p == "." || p == "..")
        && tz.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'_' | b'-' | b'+'))
        && tz.as_bytes()[0].is_ascii_uppercase();
    if name_ok && std::path::Path::new("/usr/share/zoneinfo").join(tz).is_file() {
        Ok(())
    } else {
        Err(HandBack)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_as_bun_gives_them() {
        let linux = &crate::tznames::LOCAL_ZONE[..];
        let macos = &crate::tznames_macos::LOCAL_ZONE[..];
        for table in [linux, macos] {
            assert!(table.windows(2).all(|w| w[0].0 < w[1].0));
            assert_eq!(canonical_in(table, "Asia/Tokyo"), Some("Asia/Tokyo"));
            assert_eq!(canonical_in(table, "Etc/UTC"), Some("UTC"));
            assert_eq!(canonical_in(table, "GMT"), Some("UTC"));
            assert_eq!(canonical_in(table, "US/Pacific"), Some("America/Los_Angeles"));
            assert_eq!(canonical_in(table, "asia/tokyo"), None);
            assert_eq!(canonical_in(table, ":Asia/Tokyo"), None);
            assert_eq!(canonical_in(table, ""), None);
        }
        // bun's own ICU gives IANA's names; Apple's keeps CLDR's, and has no
        // POSIX-style zones.
        assert_eq!(canonical_in(linux, "Asia/Calcutta"), Some("Asia/Kolkata"));
        assert_eq!(canonical_in(macos, "Asia/Calcutta"), Some("Asia/Calcutta"));
        assert_eq!(canonical_in(macos, "Asia/Kolkata"), Some("Asia/Calcutta"));
        assert_eq!(canonical_in(linux, "Europe/Kiev"), Some("Europe/Kyiv"));
        assert_eq!(canonical_in(macos, "Europe/Kyiv"), Some("Europe/Kiev"));
        assert_eq!(canonical_in(linux, "EST5EDT"), Some("America/New_York"));
        assert_eq!(canonical_in(macos, "EST5EDT"), None);
        assert_eq!(canonical("Asia/Calcutta"), Some(if cfg!(target_os = "macos") { "Asia/Calcutta" } else { "Asia/Kolkata" }));
    }

    /// TZ is named alike on every platform but macOS, Windows included; and
    /// what the binary cannot vouch for is handed back.
    #[test]
    fn local_zone_from_tz() {
        let zone = |vars: &[(&str, &str)]| local_zone(&Config::for_tests(vars));
        let kolkata = if cfg!(target_os = "macos") { "Asia/Calcutta" } else { "Asia/Kolkata" };
        assert_eq!(zone(&[("TZ", "Asia/Calcutta")]), Ok(kolkata));
        assert_eq!(zone(&[("TZ", "UTC")]), Ok("UTC"));
        assert_eq!(zone(&[("TZ", "")]), Err(HandBack));
        assert_eq!(zone(&[("TZ", "Not/AZone")]), Err(HandBack));
        assert_eq!(zone(&[("TZ", "Asia/Tokyo"), ("TZDIR", "/somewhere")]), Err(HandBack));
        let clock = |vars: &[(&str, &str)]| check_local_clock(&Config::for_tests(vars));
        assert_eq!(clock(&[("TZ", "Asia/Tokyo"), ("TZDIR", "/somewhere")]), Err(HandBack));
        if cfg!(windows) {
            assert_eq!(clock(&[("TZ", "Asia/Tokyo")]), Ok(()));
            assert_eq!(clock(&[("TZ", "Asia/Calcutta")]), Ok(()));
            assert_eq!(clock(&[("TZ", "Not/AZone")]), Err(HandBack));
            // jiff's rules for Morocco are not ICU's.
            assert_eq!(clock(&[("TZ", "Africa/Casablanca")]), Err(HandBack));
        }
    }

    fn info(key: &str, bias: i32) -> WindowsZoneInfo<'_> {
        // The second Sunday of March and the first of November, 02:00.
        WindowsZoneInfo { key, bias, dst_disabled: false, standard_date: [0, 11, 0, 1, 2, 0, 0, 0], daylight_date: [0, 3, 0, 2, 2, 0, 0, 0] }
    }

    /// ICU 78's windowsZones, as bun on Windows reads it.
    #[test]
    fn windows_zones_as_icu_maps_them() {
        let t = &WINDOWS_ZONES[..];
        assert!(t.windows(2).all(|w| (w[0].0, w[0].1) < (w[1].0, w[1].1)));
        // Every key has its 001 row, the one taken for any other region.
        let mut keys: Vec<&str> = t.iter().map(|r| r.0).collect();
        keys.dedup();
        assert!(keys.iter().all(|k| t.iter().any(|r| r.0 == *k && r.1 == "001")));
        assert_eq!(keys.len(), t.iter().filter(|r| r.1 == "001").count());
        // The table is for the ICU the zone names are from.
        assert!(include_str!("tznames.rs").contains(&format!("(ICU {})", crate::winzones::ICU)));

        let at = |key: &str, region: Option<&str>| windows_zone_in(t, key, region);
        assert_eq!(at("Tokyo Standard Time", Some("JP")), Some("Asia/Tokyo"));
        assert_eq!(at("Tokyo Standard Time", Some("PW")), Some("Pacific/Palau"));
        assert_eq!(at("Tokyo Standard Time", Some("US")), Some("Asia/Tokyo"));
        assert_eq!(at("Tokyo Standard Time", None), Some("Asia/Tokyo"));
        assert_eq!(at("Eastern Standard Time", Some("CA")), Some("America/Toronto"));
        assert_eq!(at("Eastern Standard Time", Some("US")), Some("America/New_York"));
        // The first of a list ICU gives several zones for.
        assert_eq!(at("Alaskan Standard Time", Some("US")), Some("America/Anchorage"));
        assert_eq!(at("UTC", Some("US")), Some("Etc/UTC"));
        // ICU's names are CLDR's: bun gives IANA's (tznames.rs).
        assert_eq!(at("India Standard Time", Some("IN")), Some("Asia/Calcutta"));
        assert_eq!(at("FLE Standard Time", Some("UA")), Some("Europe/Kiev"));
        assert_eq!(canonical_in(&crate::tznames::LOCAL_ZONE, "Asia/Calcutta"), Some("Asia/Kolkata"));
        assert_eq!(canonical_in(&crate::tznames::LOCAL_ZONE, "Europe/Kiev"), Some("Europe/Kyiv"));
        // A resource key: exact, case and all.
        assert_eq!(at("tokyo standard time", None), None);
        assert_eq!(at("Mars Standard Time", Some("JP")), None);
    }

    /// uprv_detectWindowsTimeZone's branches.
    #[test]
    fn windows_zone_as_icu_detects_it() {
        let zone = |i: &WindowsZoneInfo, region: Option<&str>| windows_zone(i, region);
        assert_eq!(zone(&info("Eastern Standard Time", 300), Some("CA")).as_deref(), Some("America/Toronto"));
        assert_eq!(zone(&info("Eastern Standard Time", 300), None).as_deref(), Some("America/New_York"));
        assert_eq!(zone(&info("Tokyo Standard Time", -540), Some("JP")).as_deref(), Some("Asia/Tokyo"));
        // An empty key (some remote desktop sessions): ICU searches the
        // registry by the localized name; handed back here.
        assert_eq!(zone(&info("", 300), Some("US")), None);
        assert_eq!(zone(&info("Mars Standard Time", 0), None), None);

        // Daylight saving time turned off: Windows clears both dates.
        let off = |key, bias| WindowsZoneInfo { dst_disabled: true, standard_date: [0; 8], daylight_date: [0; 8], ..info(key, bias) };
        assert_eq!(zone(&off("Eastern Standard Time", 300), Some("US")).as_deref(), Some("Etc/GMT+5"));
        assert_eq!(zone(&off("Tokyo Standard Time", -540), Some("JP")).as_deref(), Some("Etc/GMT-9"));
        assert_eq!(zone(&off("GMT Standard Time", 0), Some("GB")).as_deref(), Some("Etc/UTC"));
        // No Etc/GMT zone for half hours: the key's zone.
        assert_eq!(zone(&off("India Standard Time", -330), Some("IN")).as_deref(), Some("Asia/Calcutta"));
        // Turned off but with the dates still set: not off to the Control Panel.
        let half = WindowsZoneInfo { dst_disabled: true, daylight_date: [0, 11, 0, 1, 2, 0, 0, 0], ..info("Eastern Standard Time", 300) };
        assert_eq!(zone(&half, Some("US")).as_deref(), Some("America/New_York"));
        // No key, dates set alike: off.
        let keyless = WindowsZoneInfo { dst_disabled: true, daylight_date: [0, 11, 0, 1, 2, 0, 0, 0], ..info("", 300) };
        assert_eq!(zone(&keyless, None).as_deref(), Some("Etc/GMT+5"));
    }

    /// Every zone ICU can find on Windows has a name bun gives (tznames.rs)
    /// and rules in jiff's tz database, but those where jiff's rules are not
    /// ICU's, and Africa/Monrovia (Liberia, under `Greenwich Standard Time`):
    /// its 1970 offset, −00:44:30, is no whole number of minutes, so
    /// rs/tz.gen.mjs keeps no row for it and the binary hands it back.
    #[test]
    fn windows_zones_are_named() {
        let named = |z: &str| canonical_in(&crate::tznames::LOCAL_ZONE, z).map(|n| (n, jiff_zone(n).is_ok()));
        let mut from_icu: Vec<String> = WINDOWS_ZONES.iter().map(|r| r.2.to_string()).collect();
        // With daylight saving time off: Bias runs from UTC+14:00 to UTC-12:00.
        for hours in -14..=12 {
            let off = WindowsZoneInfo { dst_disabled: true, standard_date: [0; 8], daylight_date: [0; 8], ..info("UTC", hours * 60) };
            from_icu.push(windows_zone(&off, None).unwrap());
        }
        for z in &from_icu {
            match named(z) {
                Some((name, true)) => assert!(!name.is_empty()),
                Some((name, false)) => assert!(crate::quiet::DISAGREE.contains(&name), "{z} → {name}: not in jiff"),
                None => assert_eq!(z, "Africa/Monrovia", "{z}: not in tznames.rs"),
            }
        }
    }

    /// The clock on Windows: what bun 1.4.5 gives for `new Date(t)`'s
    /// getters ([year, month, date, day, hours, minutes, seconds]).
    #[test]
    fn jiff_clock_as_bun_reads_it() {
        const T: [i64; 7] = [0, 946_684_799_999, 1_000_000_000_000, 1_710_054_000_000, 1_730_617_200_000, 1_767_225_600_000, 4_102_444_799_999];
        let want: [(&str, [[i32; 7]; 7]); 4] = [
            ("Asia/Tokyo", [[1970, 0, 1, 4, 9, 0, 0], [2000, 0, 1, 6, 8, 59, 59], [2001, 8, 9, 0, 10, 46, 40], [2024, 2, 10, 0, 16, 0, 0], [2024, 10, 3, 0, 16, 0, 0], [2026, 0, 1, 4, 9, 0, 0], [2100, 0, 1, 5, 8, 59, 59]]),
            ("America/New_York", [[1969, 11, 31, 3, 19, 0, 0], [1999, 11, 31, 5, 18, 59, 59], [2001, 8, 8, 6, 21, 46, 40], [2024, 2, 10, 0, 3, 0, 0], [2024, 10, 3, 0, 2, 0, 0], [2025, 11, 31, 3, 19, 0, 0], [2099, 11, 31, 4, 18, 59, 59]]),
            ("Asia/Kolkata", [[1970, 0, 1, 4, 5, 30, 0], [2000, 0, 1, 6, 5, 29, 59], [2001, 8, 9, 0, 7, 16, 40], [2024, 2, 10, 0, 12, 30, 0], [2024, 10, 3, 0, 12, 30, 0], [2026, 0, 1, 4, 5, 30, 0], [2100, 0, 1, 5, 5, 29, 59]]),
            ("Etc/GMT+5", [[1969, 11, 31, 3, 19, 0, 0], [1999, 11, 31, 5, 18, 59, 59], [2001, 8, 8, 6, 20, 46, 40], [2024, 2, 10, 0, 2, 0, 0], [2024, 10, 3, 0, 2, 0, 0], [2025, 11, 31, 3, 19, 0, 0], [2099, 11, 31, 4, 18, 59, 59]]),
        ];
        for (zone, rows) in want {
            let tz = jiff_zone(zone).unwrap();
            for (t, w) in T.iter().zip(rows) {
                let l = local_time_in(&tz, *t).unwrap();
                let got = [l.year, l.month0 as i32, l.day as i32, l.weekday as i32, l.hour as i32, l.minute as i32, l.second as i32];
                assert_eq!(got, w, "{zone} {t}");
            }
        }
        // `Date.parse` of a local time (TZ=America/New_York): bun 1.4.5.
        let ny = jiff_zone("America/New_York").unwrap();
        let wall = |s: &str| s.parse::<jiff::civil::DateTime>().unwrap().to_zoned_datetime(jiff::tz::TimeZone::UTC).unwrap().timestamp().as_millisecond();
        assert_eq!(wall_ms_in(&ny, wall("2024-03-10T01:30")), Ok(1_710_052_200_000.0));
        assert_eq!(wall_ms_in(&ny, wall("2024-03-10T03:30")), Ok(1_710_055_800_000.0));
        assert_eq!(wall_ms_in(&ny, wall("2024-11-03T00:30")), Ok(1_730_608_200_000.0));
        assert_eq!(wall_ms_in(&ny, wall("2026-07-01T12:00")), Ok(1_782_921_600_000.0));
        // The gap and the fold: handed back, as chrono's `single()` does.
        assert_eq!(wall_ms_in(&ny, wall("2024-03-10T02:30")), Err(HandBack));
        assert_eq!(wall_ms_in(&ny, wall("2024-11-03T01:30")), Err(HandBack));
    }

    /// On Windows with bun on PATH (CI installs it): the zone and the clock
    /// as bun gives them, without TZ (the system's: CI runs this again under
    /// other Windows zones and home regions) and with TZ.
    #[cfg(windows)]
    #[test]
    fn windows_clock_as_bun_gives_it() {
        const T: [i64; 7] = [0, 946_684_799_999, 1_000_000_000_000, 1_710_054_000_000, 1_730_617_200_000, 1_767_225_600_000, 4_102_444_799_999];
        let probe = format!(
            "const z=Intl.DateTimeFormat().resolvedOptions().timeZone;console.log(JSON.stringify({{z,local:{T:?}.map(t=>{{const d=new Date(t);return[d.getFullYear(),d.getMonth(),d.getDate(),d.getDay(),d.getHours(),d.getMinutes(),d.getSeconds()]}})}}))"
        );
        let bun = |tz: Option<&str>| -> Option<serde_json::Value> {
            let mut cmd = std::process::Command::new("bun");
            cmd.args(["-e", &probe]).env_remove("TZ").env_remove("TZDIR");
            if let Some(tz) = tz {
                cmd.env("TZ", tz);
            }
            let out = cmd.output().ok()?;
            assert!(out.status.success(), "bun: {}", String::from_utf8_lossy(&out.stderr));
            Some(serde_json::from_slice(&out.stdout).expect("bun's JSON"))
        };
        let ours = |name: &str| -> serde_json::Value {
            let tz = jiff_zone(name).unwrap();
            let local: Vec<_> = T.iter().map(|t| {
                let l = local_time_in(&tz, *t).unwrap();
                serde_json::json!([l.year, l.month0, l.day, l.weekday, l.hour, l.minute, l.second])
            }).collect();
            serde_json::json!({ "z": name, "local": local })
        };
        let Some(system) = bun(None) else {
            assert!(std::env::var_os("CI").is_none(), "bun is not on PATH");
            eprintln!("bun is not on PATH: skipped");
            return;
        };
        let name = system_zone().unwrap_or_else(|_| panic!("no zone for what bun calls {}", system["z"]));
        eprintln!("system zone: {name}");
        if !crate::quiet::DISAGREE.contains(&name) {
            assert_eq!(ours(name), system);
        } else {
            assert_eq!(system["z"], name);
        }
        for tz in ["Asia/Tokyo", "Asia/Calcutta", "US/Pacific", "Europe/Kiev", "EST5EDT", "UTC", "Etc/GMT+5"] {
            let name = canonical(tz).unwrap();
            assert_eq!(ours(name), bun(Some(tz)).unwrap(), "TZ={tz}");
        }
    }
}
