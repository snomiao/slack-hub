//! The local time zone: its name, and the local clock.
//!
//! `Intl.DateTimeFormat().resolvedOptions().timeZone` is the zone as bun
//! names it. bun reads TZ when it starts and gives ICU's canonical name
//! (`Asia/Calcutta` → `Asia/Kolkata`, `Etc/UTC` → `UTC`), or, without TZ, the
//! zone /etc/localtime links to. rs/src/tznames.rs holds bun's answer for
//! every name it was asked about (rs/tz.gen.mjs); anything else is handed
//! back.
//!
//! `new Date(ms)`'s local getters (`getFullYear`, `getHours`, …) are
//! answered from chrono's local zone, where it is the one bun uses
//! ([`check_local_clock`]) and for 1970–2099 ([`local_time`]).

use crate::config::{Config, HandBack};
use crate::tznames::LOCAL_ZONE;
use chrono::{Datelike, TimeZone, Timelike};

fn canonical(name: &str) -> Option<&'static str> {
    let at = LOCAL_ZONE.binary_search_by(|(n, _)| (*n).cmp(name)).ok()?;
    Some(LOCAL_ZONE[at].1)
}

/// The local zone's name, as the TypeScript's `Intl` gives it.
pub fn local_zone(cfg: &Config) -> Result<&'static str, HandBack> {
    if cfg!(windows) || cfg.start_env.get("TZDIR").is_some() {
        return Err(HandBack);
    }
    let start = cfg.start_env.get("TZ");
    // TZ from a dotenv file is set while bun runs, which bun reads otherwise.
    if cfg.env.get("TZ") != start {
        return Err(HandBack);
    }
    if let Some(tz) = start {
        return canonical(tz).ok_or(HandBack);
    }
    // ICU on Linux: the link /etc/localtime, after its first "/zoneinfo/".
    if !cfg!(target_os = "linux") {
        return Err(HandBack);
    }
    let target = std::fs::read_link("/etc/localtime").map_err(|_| HandBack)?;
    let target = target.to_str().ok_or(HandBack)?;
    let at = target.find("/zoneinfo/").ok_or(HandBack)?;
    canonical(&target[at + "/zoneinfo/".len()..]).ok_or(HandBack)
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

/// Whether the local zone bun would use is the one chrono reads: TZ unset
/// (the system's), `UTC`, or a zone name with a tz database file. bun treats
/// any other TZ (POSIX rules like `EST5EDT`, an unknown name, an empty
/// value) as UTC where chrono would not, and TZ set from a dotenv file
/// reaches bun but not chrono.
pub fn check_local_clock(cfg: &Config) -> Result<(), HandBack> {
    let start = cfg.start_env.get("TZ");
    if cfg.env.get("TZ") != start || cfg.start_env.get("TZDIR").is_some() {
        return Err(HandBack);
    }
    let Some(tz) = start else { return Ok(()) };
    if cfg!(windows) {
        return Err(HandBack);
    }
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
        assert!(LOCAL_ZONE.windows(2).all(|w| w[0].0 < w[1].0));
        assert_eq!(canonical("Asia/Tokyo"), Some("Asia/Tokyo"));
        assert_eq!(canonical("Etc/UTC"), Some("UTC"));
        assert_eq!(canonical("GMT"), Some("UTC"));
        assert_eq!(canonical("Asia/Calcutta"), Some("Asia/Kolkata"));
        assert_eq!(canonical("asia/tokyo"), None);
        assert_eq!(canonical(":Asia/Tokyo"), None);
        assert_eq!(canonical(""), None);
    }
}
