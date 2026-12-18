//! The local time zone: its name, and the local clock.
//!
//! `Intl.DateTimeFormat().resolvedOptions().timeZone` is the zone as bun
//! names it. bun reads TZ when it starts and gives ICU's canonical name
//! (`Asia/Calcutta` → `Asia/Kolkata`, `Etc/UTC` → `UTC`), or, without TZ, the
//! zone ICU finds for the system. rs/src/tznames.rs holds bun's answer for
//! every name it was asked about (rs/tz.gen.mjs). bun on macOS answers from
//! Apple's ICU, which keeps the older names (`Asia/Calcutta`, `Europe/Kiev`)
//! and knows no `EST5EDT`: there the table is rs/src/tznames_macos.rs,
//! recorded on a Mac. What bun makes of a TZ the table does not list was
//! measured on Linux and macOS ([`startup_zone`]): a name in another case is
//! that zone, spelled as ICU spells it; a `:` before a name is dropped; a
//! name ICU knows that the table leaves out is itself; anything else that
//! looks like a zone name is UTC; and a POSIX rule (`<+09>-9`,
//! `EST5EDT,M3.2.0,M11.1.0`) is no zone name at all, so the system's zone.
//! A TZ in a dotenv file ts/cli.ts reads is never set ([`effective_zone`]).
//!
//! Without TZ, ICU on Linux and macOS names the system's zone after the path
//! /etc/localtime leads to ([`unix_system_zone`]), or, where that names no
//! zone, after a zone file with the same bytes; with no /etc/localtime, or
//! one that cannot be read, the zone is UTC. bun on Windows brings the ICU
//! it brings on Linux (bun.exe embeds the same icudt78l), so TZ is named from
//! rs/src/tznames.rs there too. Without TZ, ICU asks Windows for its time
//! zone and the user's home region and maps the two with its windowsZones
//! table: rs/src/winzones.rs, which [`windows_zone`] reads as ICU does.
//!
//! `new Date(ms)`'s local getters (`getFullYear`, `getHours`, …) and every
//! zone's wall clock (`Intl.DateTimeFormat` with a `timeZone`) come from
//! the time zone data the runtime carries: bun's own ICU's on Linux and
//! Windows, the system's ICU's on macOS. This binary reads its own copy of
//! the tz database (jiff's bundled one), of another edition, on every
//! system. Where a country changed its clocks between the two editions they
//! read a stretch of time differently, and the binary gives its own, newer
//! reading: [`READ_DIFFERENTLY_ICU`] and [`READ_DIFFERENTLY_MACOS`] list
//! every such stretch, found by comparing every zone with bun
//! (`every_zone_is_read_as_bun_reads_it`, rs/clock.mjs). Past the years
//! jiff holds (±9999), the clock is read 400 years nearer, where the
//! Gregorian calendar and the zone's rules repeat.

use crate::config::{Config, HandBack};
#[cfg(target_os = "macos")]
use crate::tznames_macos::LOCAL_ZONE;
#[cfg(not(target_os = "macos"))]
use crate::tznames::LOCAL_ZONE;
#[cfg(any(test, windows))]
use crate::winzones::WINDOWS_ZONES;
use std::sync::OnceLock;

/// bun's name for a zone by the name TZ gives it, from its table of names.
pub fn bun_canonical(name: &str) -> Option<&'static str> {
    canonical_in(&LOCAL_ZONE, name)
}

fn canonical_in(table: &[(&str, &'static str)], name: &str) -> Option<&'static str> {
    let at = table.binary_search_by(|(n, _)| (*n).cmp(name)).ok()?;
    Some(table[at].1)
}

/// The names one platform's table lists and the other's does not: what the
/// table at hand leaves of them, its ICU does not know (Apple's has no
/// `EST5EDT`, bun's own no `Asia/Choibalsan`). `the_tables_differ_in_these`
/// keeps it to the tables.
const LISTED_ELSEWHERE: [&str; 5] = ["Asia/Choibalsan", "CST6CDT", "EST5EDT", "MST7MDT", "PST8PDT"];

fn listed_anywhere(name: &str) -> bool {
    canonical_in(&LOCAL_ZONE, name).is_some() || LISTED_ELSEWHERE.contains(&name)
}

/// A zone of jiff's that neither table lists (`Africa/Monrovia`, whose
/// offset in 1970 is no whole number of minutes, so rs/tz.gen.mjs keeps no
/// row for it): bun gives it by its own name. `Factory` is no zone to ICU.
fn jiff_only(name: &str) -> Option<&'static str> {
    if name == "Factory" || listed_anywhere(name) || jiff::tz::TimeZone::get(name).is_err() {
        return None;
    }
    let found = jiff::tz::db().available().find(|n| n.as_str() == name)?;
    Some(Box::leak(found.as_str().to_string().into_boxed_str()))
}

/// bun's name for the zone ICU takes `name` to be, in a table of bun's
/// names: the table's row; else a row whose name differs only in ASCII case,
/// as ICU spells that name (`asia/calcutta` is `Asia/Calcutta`, not the
/// table's `Asia/Kolkata`), but `gmt+0`, which ICU reads as an offset, UTC;
/// else a zone of jiff's no table lists. `None`: ICU knows no such zone.
fn named_in(table: &[(&'static str, &'static str)], name: &str) -> Option<&'static str> {
    if let Some(found) = canonical_in(table, name) {
        return Some(found);
    }
    if let Some((spelled, value)) = table.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)) {
        return Some(if spelled.starts_with("GMT+") || spelled.starts_with("GMT-") { value } else { spelled });
    }
    jiff_only(name)
}

fn named(name: &str) -> Option<&'static str> {
    named_in(&LOCAL_ZONE, name)
}

/// The zone bun has from TZ as it starts (`None`: unset). ICU takes TZ as a
/// zone name when it looks like one ([`is_valid_olson_id`]), a `:` before it
/// dropped; a name it does not know is then UTC. Anything else (a POSIX
/// rule) is no name, and the zone is the system's.
///
/// On Windows ICU does not read TZ itself, and bun takes only a name as the
/// table has it: a `:` or another case makes it UTC there.
fn startup_zone(tz: Option<&str>) -> &'static str {
    match tz {
        Some(raw) if cfg!(windows) && is_valid_olson_id(raw) => canonical_in(&LOCAL_ZONE, raw).or_else(|| jiff_only(raw)).unwrap_or("UTC"),
        Some(raw) if is_valid_olson_id(raw) => named(raw.strip_prefix(':').unwrap_or(raw)).unwrap_or("UTC"),
        _ => system_zone(),
    }
}

/// The zone bun names for this configuration: TZ as bun started with it.
/// A TZ in a dotenv file ts/cli.ts reads never reaches bun's clock:
/// loadDotenv sets only keys not `in process.env`, and bun's process.env
/// has `TZ` in it even when it is unset.
fn effective_zone(cfg: &Config) -> &'static str {
    startup_zone(cfg.start_env.get("TZ"))
}

/// The local zone's name, as the TypeScript's `Intl` gives it; from here
/// on the local clock reads this zone. Never `Err`.
pub fn local_zone(cfg: &Config) -> Result<&'static str, HandBack> {
    let name = effective_zone(cfg);
    CLOCK.get_or_init(|| with_zone(name));
    Ok(name)
}

/// The zone, as jiff knows it, by bun's name; UTC for a name jiff lacks.
fn with_zone(name: &'static str) -> (&'static str, jiff::tz::TimeZone) {
    (name, jiff_zone(name))
}

/// The zone the local clock is read in: the configuration's, once a command
/// has asked for it ([`check_local_clock`], [`local_zone`]); until then, TZ
/// as this process has it, else the system's.
static CLOCK: OnceLock<(&'static str, jiff::tz::TimeZone)> = OnceLock::new();

fn clock() -> &'static (&'static str, jiff::tz::TimeZone) {
    CLOCK.get_or_init(|| with_zone(startup_zone(std::env::var("TZ").ok().as_deref())))
}

/// The zone bun's ICU finds without TZ, as bun names it; UTC where it finds
/// none. Looked up once.
fn system_zone() -> &'static str {
    static SYSTEM: OnceLock<&'static str> = OnceLock::new();
    SYSTEM.get_or_init(|| {
        #[cfg(windows)]
        let name = win::system_zone();
        #[cfg(not(windows))]
        let name = unix_system_zone(std::path::Path::new("/etc/localtime"), std::path::Path::new("/usr/share/zoneinfo"));
        named(&name).unwrap_or("UTC")
    })
}

/// ICU's uprv_tzname without TZ, on Linux and macOS: the path /etc/localtime
/// leads to, with every link followed (`realpath`), names the zone after its
/// first `/zoneinfo/` (`/usr/share/zoneinfo/Asia/Tokyo`; on macOS
/// `/private/var/db/timezone/tz/2026e.1.0/zoneinfo/Asia/Tokyo`), the
/// `posix/` or `right/` before it cut off. Where that names no zone (a file
/// of its own, a link elsewhere, a name that is no zone's), ICU looks in
/// `zoneinfo` for a zone file with the same bytes ([`zone_with_bytes`]). An
/// /etc/localtime that is missing or cannot be read is UTC.
#[cfg(not(windows))]
fn unix_system_zone(localtime: &std::path::Path, zoneinfo: &std::path::Path) -> String {
    let Ok(meta) = std::fs::symlink_metadata(localtime) else { return "UTC".into() };
    if meta.file_type().is_symlink() {
        let real = std::fs::canonicalize(localtime).ok();
        if let Some(name) = real.as_deref().and_then(std::path::Path::to_str).and_then(zone_after_zoneinfo) {
            return name;
        }
    }
    let Ok(bytes) = std::fs::read(localtime) else { return "UTC".into() };
    zone_with_bytes(zoneinfo, &bytes).unwrap_or_else(|| "UTC".into())
}

/// The zone a zone file's path names: what follows its first `/zoneinfo/`,
/// without a `posix/` or `right/`, when it is a name ICU takes and knows.
#[cfg(any(test, not(windows)))]
fn zone_after_zoneinfo(real: &str) -> Option<String> {
    let (_, name) = real.split_once("/zoneinfo/")?;
    let name = name.strip_prefix("posix/").or_else(|| name.strip_prefix("right/")).unwrap_or(name);
    (!name.is_empty() && is_valid_olson_id(name) && named(name).is_some()).then(|| name.to_string())
}

/// ICU's searchForTZFile: a zone under `zoneinfo` whose file has these
/// bytes. ICU takes the first it meets, in the order the directory lists
/// them; here, of the names that read alike, the zone most of them are
/// bun's name for (`GB` and `Europe/Belfast` are `Europe/London`), then the
/// first in sorted order.
#[cfg(any(test, not(windows)))]
fn zone_with_bytes(zoneinfo: &std::path::Path, bytes: &[u8]) -> Option<String> {
    fn walk(dir: &std::path::Path, prefix: &str, bytes: &[u8], found: &mut Vec<String>) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        let mut entries: Vec<_> = entries.filter_map(Result::ok).collect();
        entries.sort_by_key(std::fs::DirEntry::file_name);
        for entry in entries {
            let Some(file) = entry.file_name().to_str().map(str::to_string) else { continue };
            if prefix.is_empty() && matches!(file.as_str(), "posix" | "right" | "posixrules" | "localtime") {
                continue;
            }
            let name = format!("{prefix}{file}");
            let path = entry.path();
            let Ok(meta) = std::fs::metadata(&path) else { continue };
            if meta.is_dir() {
                walk(&path, &format!("{name}/"), bytes, found);
            } else if meta.len() == bytes.len() as u64 && std::fs::read(&path).is_ok_and(|b| b == bytes) {
                found.push(name);
            }
        }
    }
    let mut found = Vec::new();
    walk(zoneinfo, "", bytes, &mut found);
    let zones: Vec<(String, &'static str)> = found.into_iter().filter(|n| is_valid_olson_id(n)).filter_map(|n| named(&n).map(|z| (n, z))).collect();
    let votes = |zone: &str| zones.iter().filter(|(_, z)| *z == zone).count();
    let best = zones.iter().map(|(_, z)| *z).max_by(|a, b| votes(a).cmp(&votes(b)).then(b.cmp(a)))?;
    zones.into_iter().find(|(_, z)| *z == best).map(|(n, _)| n)
}

/// ICU's isValidOlsonID: no digits but at most two at the end (`Etc/GMT+10`),
/// and no comma; or one of the four zones of the United States named by
/// their rule. ICU reads anything else in TZ as no zone name.
fn is_valid_olson_id(id: &str) -> bool {
    let b = id.as_bytes();
    let mut i = b.iter().take_while(|c| !c.is_ascii_digit() && **c != b',').count();
    let max = i + 2;
    while i < b.len() && b[i].is_ascii_digit() && i < max {
        i += 1;
    }
    i == b.len() || ["PST8PDT", "MST7MDT", "CST6CDT", "EST5EDT"].contains(&id)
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
/// (GetUserGeoID's ISO 3166 code) is `region`. Where ICU would search the
/// registry for the zone's localized name (no key, or a key windowsZones
/// lacks), the zone of the bias: `Etc/GMT±h` for whole hours, else UTC.
#[cfg(any(test, windows))]
fn windows_zone(info: &WindowsZoneInfo, region: Option<&str>) -> String {
    let fixed = || match info.bias {
        0 => "Etc/UTC".to_string(),
        // Bias has the sign Etc/GMT names have: UTC+03:00 is Etc/GMT-3.
        b if b % 60 == 0 => format!("Etc/GMT{:+}", b / 60),
        _ => "Etc/UTC".to_string(),
    };
    // Daylight saving time turned off in the Control Panel, as the Control
    // Panel tells: a fixed offset, when it is whole hours.
    let no_dates = info.standard_date == [0; 8];
    let off = if info.key.is_empty() { !no_dates } else { no_dates };
    if info.dst_disabled && info.standard_date == info.daylight_date && off && info.bias % 60 == 0 {
        return fixed();
    }
    if info.key.is_empty() {
        return fixed();
    }
    windows_zone_in(&WINDOWS_ZONES, info.key, region).map_or_else(fixed, str::to_string)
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
    /// what Windows says; UTC when Windows says nothing.
    pub fn system_zone() -> String {
        // SAFETY: all zeros is a valid DYNAMIC_TIME_ZONE_INFORMATION (ICU
        // starts from one too), and the call writes no more than the struct.
        let mut info: DynamicTimeZoneInformation = unsafe { std::mem::zeroed() };
        if unsafe { GetDynamicTimeZoneInformation(&mut info) } == TIME_ZONE_ID_INVALID {
            return "Etc/UTC".into();
        }
        let key = until_nul(&info.time_zone_key_name).unwrap_or_default();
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

/// A zone of jiff's tz database by bun's name for it; UTC for a name jiff
/// does not know.
fn jiff_zone(name: &str) -> jiff::tz::TimeZone {
    jiff::tz::TimeZone::get(name).unwrap_or(jiff::tz::TimeZone::UTC)
}

// ───────────── where bun's zone data is not this binary's ─────────────

/// One stretch of time in which bun reads a zone differently from jiff's
/// tz database: the zone, from and until (RFC 3339).
#[cfg(test)]
pub type Listed = (&'static str, &'static str, &'static str);

/// What differs between bun 1.4.0's ICU (78.3, the data inside it, on Linux
/// and Windows alike) and jiff's tzdb 2026f (`jiff-tzdb` 1.0.0), from 1970 to
/// 2099, as `every_zone_is_read_as_bun_reads_it` found on Linux. The same as
/// snomiao/qqdocs measured with bun 1.4.5. The binary gives jiff's reading
/// there, the newer edition's.
#[cfg(test)]
pub const READ_DIFFERENTLY_ICU: &[Listed] = &[
    // Morocco, from September 2026 on: bun an hour ahead.
    ("Africa/Casablanca", "2026-09-20T01:00:00Z", "2099-12-31T10:05:09Z"),
    ("Africa/El_Aaiun", "2026-09-20T01:00:00Z", "2099-12-31T10:05:09Z"),
    // Colombia: the day in May 1992 on which summer time began.
    ("America/Bogota", "1992-05-02T05:00:00Z", "1992-05-02T13:52:59Z"),
    // Western Canada: every winter from November 2026 on. jiff's data keeps
    // these zones on summer time, bun's does not.
    ("America/Edmonton", "2026-11-01T08:00:00Z", "2099-12-31T10:05:09Z"),
    ("America/Inuvik", "2026-11-01T08:00:00Z", "2099-12-31T10:05:09Z"),
    ("America/Rainy_River", "2026-11-01T07:00:00Z", "2099-12-31T10:05:09Z"),
    ("America/Vancouver", "2026-11-01T09:00:00Z", "2099-12-31T10:05:09Z"),
    ("America/Winnipeg", "2026-11-01T07:00:00Z", "2099-12-31T10:05:09Z"),
    ("America/Yellowknife", "2026-11-01T08:00:00Z", "2099-12-31T10:05:09Z"),
    ("Canada/Central", "2026-11-01T07:00:00Z", "2099-12-31T10:05:09Z"),
    ("Canada/Mountain", "2026-11-01T08:00:00Z", "2099-12-31T10:05:09Z"),
    ("Canada/Pacific", "2026-11-01T09:00:00Z", "2099-12-31T10:05:09Z"),
    // Cuba: the winter of 2026, an hour apart as well.
    ("America/Havana", "2026-11-01T15:19:55Z", "2027-03-13T00:31:27Z"),
    ("Cuba", "2026-11-01T15:19:55Z", "2027-03-13T00:31:27Z"),
    // Iran: an hour of one night in May 1979.
    ("Asia/Tehran", "1979-05-25T20:30:00Z", "1979-05-25T21:30:01Z"),
    ("Iran", "1979-05-25T20:30:00Z", "1979-05-25T21:30:01Z"),
];

/// The same for macOS, where bun reads the system's ICU and the system's
/// edition of its data: what differs from tzdb 2026f in the editions of
/// [`MACOS_EDITIONS_COMPARED`] (snomiao/qqdocs's and onenote-cli's
/// measurements on macOS 27, bun 1.4.4 and 1.4.5, where how far apart the
/// two are was not recorded; `every_zone_is_read_as_bun_reads_it` runs on the
/// Mac of CI and fails on anything else).
#[cfg(test)]
pub const READ_DIFFERENTLY_MACOS: &[Listed] = &[
    // Cuba: the winter of 2026, as on Linux.
    ("America/Havana", "2026-11-01T15:19:55Z", "2027-03-13T00:31:27Z"),
    ("Cuba", "2026-11-01T15:19:55Z", "2027-03-13T00:31:27Z"),
    // The four zones of the United States named by their rule: macOS's ICU
    // does not know them and shows UTC, every time.
    ("CST6CDT", "1970-01-01T03:00:17Z", "2099-12-31T10:05:09Z"),
    ("EST5EDT", "1970-01-01T03:00:17Z", "2099-12-31T10:05:09Z"),
    ("MST7MDT", "1970-01-01T03:00:17Z", "2099-12-31T10:05:09Z"),
    ("PST8PDT", "1970-01-01T03:00:17Z", "2099-12-31T10:05:09Z"),
];

/// The stretches of this platform's bun.
#[cfg(all(test, not(target_os = "macos")))]
const READ_DIFFERENTLY: &[Listed] = READ_DIFFERENTLY_ICU;
#[cfg(all(test, target_os = "macos"))]
const READ_DIFFERENTLY: &[Listed] = READ_DIFFERENTLY_MACOS;

/// How far around a listed stretch it counts, on both sides: the
/// comparison steps through the years in strides shorter than this.
#[cfg(test)]
const MARGIN_MS: i64 = 3 * 86_400_000;

/// The years compared, 1970 to 2099, in ms since 1970.
#[cfg(test)]
const COMPARED_MS: std::ops::Range<i64> = 0..4_102_444_800_000;

/// The editions of the time zone data that macOS's own ICU has been
/// compared in. bun on macOS uses the system's ICU (libicucore), which reads
/// the data from /var/db/timezone/icutz: a link to the edition the system
/// has installed (`…/tz/2026e.1.0/icutz`), which macOS moves on by itself.
/// `every_zone_is_read_as_bun_reads_it` fails on a Mac with another one.
#[cfg(all(test, target_os = "macos"))]
pub const MACOS_EDITIONS_COMPARED: [&str; 2] = ["2026e", "2026f"];

/// The edition of the data in a directory of ICU's time zone files, from
/// the name of the directory it lies in (`…/2026e.1.0/icutz`).
#[cfg(test)]
fn edition_of(icutz: &std::path::Path) -> Option<String> {
    if !std::fs::metadata(icutz.join("icutz44l.dat")).is_ok_and(|meta| meta.is_file()) {
        return None;
    }
    let version = icutz.parent()?.file_name()?.to_str()?;
    let edition = version.split('.').next()?;
    let (year, letter) = edition.split_at_checked(4)?;
    (year.bytes().all(|b| b.is_ascii_digit()) && letter.len() == 1 && letter.bytes().all(|b| b.is_ascii_lowercase())).then(|| edition.to_string())
}

/// The edition of the time zone data bun reads on this Mac: where
/// /var/db/timezone/icutz leads.
#[cfg(all(test, target_os = "macos"))]
fn system_edition() -> Option<String> {
    let target = std::fs::read_link("/var/db/timezone/icutz").ok()?;
    edition_of(&std::path::Path::new("/var/db/timezone").join(target))
}

/// Whether `ms` lies in a stretch of `list` for the zone `name`, or within
/// the margin around one.
#[cfg(test)]
pub fn listed_in(list: &[Listed], name: &str, ms: i64) -> bool {
    let at = |time: &str| time.parse::<jiff::Timestamp>().map_or(0, jiff::Timestamp::as_millisecond);
    list.iter().any(|(zone, from, until)| *zone == name && (at(from) - MARGIN_MS..at(until) + MARGIN_MS).contains(&ms))
}

/// `Date.now()`.
pub fn now_ms() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_millis() as f64)
}

/// 400 Gregorian years in ms: the calendar, the weekdays and a zone's
/// rules repeat after them.
const CYCLE_MS: i64 = 146_097 * 86_400_000;

/// `ms` moved by whole 400-year cycles into what jiff holds (a few days
/// inside its ±9999 years), and the cycles moved.
fn into_range(ms: i64) -> (i64, i64) {
    let lo = jiff::Timestamp::MIN.as_millisecond() + 2 * 86_400_000;
    let hi = jiff::Timestamp::MAX.as_millisecond() - 2 * 86_400_000;
    if ms > hi {
        let k = (ms - hi) / CYCLE_MS + 1;
        (ms - k * CYCLE_MS, k)
    } else if ms < lo {
        let k = (lo - ms) / CYCLE_MS + 1;
        (ms + k * CYCLE_MS, -k)
    } else {
        (ms, 0)
    }
}

/// A moment in a zone: its wall clock, its offset (seconds east of UTC) and
/// whether that is daylight saving time. Any moment a Date holds.
pub fn zoned(tz: &jiff::tz::TimeZone, ms: i64) -> (jiff::civil::DateTime, i64, i32, bool) {
    let (t, cycles) = into_range(ms);
    let ts = jiff::Timestamp::from_millisecond(t).unwrap_or(jiff::Timestamp::UNIX_EPOCH);
    let info = tz.to_offset_info(ts);
    (tz.to_datetime(ts), cycles * 400, info.offset().seconds(), info.dst().is_dst())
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
/// Never `Err`.
pub fn local_time(ms: f64) -> Result<Option<LocalTime>, HandBack> {
    if !ms.is_finite() || ms.abs() > 8.64e15 {
        return Ok(None);
    }
    Ok(Some(local_time_in(&clock().1, ms.trunc() as i64)))
}

/// `new Date(t)`'s local getters in a zone of jiff's.
fn local_time_in(tz: &jiff::tz::TimeZone, t: i64) -> LocalTime {
    let (d, years, _, _) = zoned(tz, t);
    LocalTime {
        year: i32::from(d.year()) + years as i32,
        month0: d.month() as u32 - 1,
        day: d.day() as u32,
        weekday: d.weekday().to_sunday_zero_offset() as u32,
        hour: d.hour() as u32,
        minute: d.minute() as u32,
        second: d.second() as u32,
    }
}

/// The local zone's offset, in ms, for a wall-clock time given as the epoch
/// ms it would be in UTC, as JavaScriptCore takes it (ICU's
/// getTimeZoneOffsetFromLocal, UCAL_TZ_LOCAL_FORMER both ways): in a gap the
/// offset before it (2:30 that a spring change skips is 3:30), in a fold the
/// earlier one.
pub fn offset_from_local(cfg: &Config, wall: i64) -> i64 {
    former_offset(&jiff_zone(effective_zone(cfg)), wall)
}

fn former_offset(tz: &jiff::tz::TimeZone, wall: i64) -> i64 {
    use jiff::tz::AmbiguousOffset;
    let (w, _) = into_range(wall);
    let civil = jiff::tz::TimeZone::UTC.to_datetime(jiff::Timestamp::from_millisecond(w).unwrap_or(jiff::Timestamp::UNIX_EPOCH));
    let offset = match tz.to_ambiguous_timestamp(civil).offset() {
        AmbiguousOffset::Unambiguous { offset } => offset,
        AmbiguousOffset::Gap { before, .. } | AmbiguousOffset::Fold { before, .. } => before,
    };
    i64::from(offset.seconds()) * 1000
}

/// The instant a wall-clock time in the local zone is, the wall clock given
/// as the epoch ms it would be in UTC (`new Date(y, m, d, h, mi, s, ms)`).
/// The caller has asked for the local clock ([`check_local_clock`]). Never
/// `Err`.
pub fn local_wall_ms(wall: i64) -> Result<f64, HandBack> {
    Ok((wall - former_offset(&clock().1, wall)) as f64)
}

/// Sets the local clock to the zone bun would use for this configuration
/// (TZ as bun started with it). Never `Err`.
pub fn check_local_clock(cfg: &Config) -> Result<(), HandBack> {
    local_zone(cfg).map(drop)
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
        assert_eq!(named("Asia/Calcutta"), Some(if cfg!(target_os = "macos") { "Asia/Calcutta" } else { "Asia/Kolkata" }));
        // In another case: the name as the table spells it, not its zone.
        assert_eq!(named_in(linux, "ASIA/CALCUTTA"), Some("Asia/Calcutta"));
        assert_eq!(named_in(linux, "asia/kolkata"), Some("Asia/Kolkata"));
        assert_eq!(named_in(linux, "etc/utc"), Some("Etc/UTC"));
        assert_eq!(named_in(linux, "gmt+0"), Some("UTC"));
        assert_eq!(named_in(linux, "gmt0"), Some("GMT0"));
        // A zone of jiff's no table lists is itself; one the other table
        // lists is unknown here.
        assert_eq!(named_in(linux, "Africa/Monrovia"), Some("Africa/Monrovia"));
        assert_eq!(named_in(macos, "Africa/Monrovia"), Some("Africa/Monrovia"));
        assert_eq!(named_in(macos, "EST5EDT"), None);
        assert_eq!(named_in(linux, "Not/AZone"), None);
    }

    #[test]
    fn the_tables_differ_in_these() {
        let keys = |table: &[(&'static str, &'static str)]| table.iter().map(|r| r.0).collect::<std::collections::BTreeSet<_>>();
        let (linux, macos) = (keys(&crate::tznames::LOCAL_ZONE), keys(&crate::tznames_macos::LOCAL_ZONE));
        let mut differ: Vec<&str> = linux.symmetric_difference(&macos).copied().collect();
        differ.sort_unstable();
        assert_eq!(differ, LISTED_ELSEWHERE);
    }

    /// TZ as bun reads it when it starts.
    #[test]
    fn local_zone_from_tz() {
        let system = system_zone();
        let kolkata = if cfg!(target_os = "macos") { "Asia/Calcutta" } else { "Asia/Kolkata" };
        assert_eq!(startup_zone(Some("Asia/Calcutta")), kolkata);
        let elsewhere = |name: &'static str| if cfg!(windows) { "UTC" } else { name };
        assert_eq!(startup_zone(Some(":Asia/Tokyo")), elsewhere("Asia/Tokyo"));
        assert_eq!(startup_zone(Some("asia/tokyo")), elsewhere("Asia/Tokyo"));
        assert_eq!(startup_zone(Some("UTC")), "UTC");
        // A name ICU does not know: UTC.
        for unknown in ["", "Not/AZone", "JST-9", "UTC0", "GMT+9", "::Asia/Tokyo", "Asia/Tokyo ", "Factory"] {
            assert_eq!(startup_zone(Some(unknown)), "UTC", "{unknown:?}");
        }
        // No zone name at all: the system's.
        for rule in ["<+09>-9", "EST5EDT,M3.2.0,M11.1.0", "est5edt", ":EST5EDT"] {
            assert_eq!(startup_zone(Some(rule)), system, "{rule:?}");
        }
        assert_eq!(startup_zone(Some("EST5EDT")), if cfg!(target_os = "macos") { "UTC" } else { "America/New_York" });
        assert_eq!(startup_zone(None), system);
        let zone = |vars: &[(&str, &str)]| effective_zone(&Config::for_tests(vars));
        assert_eq!(zone(&[("TZ", "Asia/Tokyo"), ("TZDIR", "/somewhere")]), "Asia/Tokyo");
    }

    #[test]
    fn the_system_zone_is_named_after_zoneinfo() {
        let name = |path: &str| zone_after_zoneinfo(path);
        assert_eq!(name("/usr/share/zoneinfo/Asia/Tokyo").unwrap(), "Asia/Tokyo");
        assert_eq!(name("/usr/share/zoneinfo/Etc/UTC").unwrap(), "Etc/UTC");
        assert_eq!(name("/usr/share/zoneinfo/Etc/GMT+10").unwrap(), "Etc/GMT+10");
        assert_eq!(name("/private/var/db/timezone/tz/2026e.1.0/zoneinfo/America/New_York").unwrap(), "America/New_York");
        assert_eq!(name("/usr/share/zoneinfo/posix/Asia/Tokyo").unwrap(), "Asia/Tokyo");
        assert_eq!(name("/usr/share/zoneinfo/right/UTC").unwrap(), "UTC");
        for odd in ["/etc/localtime", "/usr/share/zoneinfo", "/usr/share/zoneinfo/", "/a/zoneinfo/b/zoneinfo/UTC", "/usr/share/zoneinfo/Etc/GMT+100", "/usr/share/zoneinfo/AST4ADT", "/usr/share/zoneinfo/a,b", "/usr/share/zoneinfo/Mars/Base"] {
            assert!(name(odd).is_none(), "{odd}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn the_system_zone_is_where_the_link_leads() {
        let root = std::env::temp_dir().join(format!("slack-hub-localtime-{}", std::process::id()));
        let zoneinfo = root.join("share/zoneinfo");
        let zones = zoneinfo.join("Asia");
        std::fs::create_dir_all(&zones).unwrap();
        std::fs::create_dir_all(zoneinfo.join("Europe")).unwrap();
        std::fs::create_dir_all(zoneinfo.join("posix/Asia")).unwrap();
        std::fs::write(zones.join("Tokyo"), b"TZif tokyo").unwrap();
        std::fs::write(zoneinfo.join("Japan"), b"TZif tokyo").unwrap();
        std::fs::write(zoneinfo.join("posix/Asia/Tokyo"), b"TZif tokyo").unwrap();
        for (name, bytes) in [("GB", "london"), ("Europe/London", "london"), ("Europe/Belfast", "london"), ("Europe/Guernsey", "london")] {
            std::fs::write(zoneinfo.join(name), format!("TZif {bytes}")).unwrap();
        }
        let link = |name: &str, to: &std::path::Path| {
            let at = root.join(name);
            std::os::unix::fs::symlink(to, &at).unwrap();
            at
        };
        let zone = |at: &std::path::Path| unix_system_zone(at, &zoneinfo);
        assert_eq!(zone(&link("direct", &zones.join("Tokyo"))), "Asia/Tokyo");
        assert_eq!(zone(&link("twice", &root.join("direct"))), "Asia/Tokyo");
        // A file of its own: the zone with the same bytes, the one most of
        // its names are.
        std::fs::write(root.join("copy"), b"TZif tokyo").unwrap();
        assert_eq!(named(&zone(&root.join("copy"))), Some("Asia/Tokyo"));
        std::fs::write(root.join("london"), b"TZif london").unwrap();
        assert_eq!(named(&zone(&root.join("london"))), Some("Europe/London"));
        // A link elsewhere: the same.
        std::fs::write(root.join("elsewhere"), b"TZif tokyo").unwrap();
        assert_eq!(named(&zone(&link("outside", &root.join("elsewhere")))), Some("Asia/Tokyo"));
        // A link to nothing, bytes nobody has, none at all: UTC.
        assert_eq!(zone(&link("dangling", &zones.join("Nowhere"))), "UTC");
        std::fs::write(root.join("odd"), b"TZif odd").unwrap();
        assert_eq!(zone(&root.join("odd")), "UTC");
        assert_eq!(zone(&root.join("missing")), "UTC");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_edition_of_icus_data_is_the_name_of_its_directory() {
        let root = std::env::temp_dir().join(format!("slack-hub-editions-{}", std::process::id()));
        let make = |version: &str, with_data: bool| {
            let icutz = root.join(version).join("icutz");
            std::fs::create_dir_all(&icutz).unwrap();
            if with_data {
                std::fs::write(icutz.join("icutz44l.dat"), b"").unwrap();
            }
            icutz
        };
        assert_eq!(edition_of(&make("2026e.1.0", true)).as_deref(), Some("2026e"));
        assert_eq!(edition_of(&make("2027a", true)).as_deref(), Some("2027a"));
        assert_eq!(edition_of(&make("2026f.1.0", false)), None);
        for odd in ["26e.1.0", "2026.1.0", "2026ee.1.0", "2026E.1.0", "latest"] {
            assert_eq!(edition_of(&make(odd, true)), None, "{odd}");
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_stretches_bun_reads_otherwise() {
        let ms = |t: &str| t.parse::<jiff::Timestamp>().unwrap().as_millisecond();
        assert!(listed_in(READ_DIFFERENTLY_ICU, "Africa/Casablanca", ms("2026-09-17T01:00:01Z")));
        assert!(!listed_in(READ_DIFFERENTLY_ICU, "Africa/Casablanca", ms("2026-09-17T00:59:59Z")));
        assert!(listed_in(READ_DIFFERENTLY_ICU, "America/Bogota", ms("1992-05-05T13:52:58Z")));
        assert!(!listed_in(READ_DIFFERENTLY_ICU, "America/Bogota", ms("1992-05-05T13:53:00Z")));
        assert!(!listed_in(READ_DIFFERENTLY_ICU, "Asia/Tokyo", ms("2026-12-01T00:00:00Z")));
        assert!(listed_in(READ_DIFFERENTLY_MACOS, "EST5EDT", 0));
        assert!(!listed_in(READ_DIFFERENTLY_MACOS, "America/New_York", 0));
        // Every stretch is read right.
        for (zone, from, until) in READ_DIFFERENTLY_ICU.iter().chain(READ_DIFFERENTLY_MACOS) {
            assert!(jiff::tz::TimeZone::get(zone).is_ok(), "{zone}");
            assert!(ms(from) < ms(until), "{zone}");
        }
    }

    /// Past jiff's ±9999 years, 400 years nearer: the moments a Date holds
    /// at both ends, as bun 1.4.4 reads them in Tokyo and New York.
    #[test]
    fn the_clock_at_the_ends_of_time() {
        let tokyo = jiff_zone("Asia/Tokyo");
        let ny = jiff_zone("America/New_York");
        let l = local_time_in(&tokyo, 8_640_000_000_000_000);
        assert_eq!((l.year, l.month0, l.day, l.hour, l.weekday), (275760, 8, 13, 9, 6));
        let l = local_time_in(&ny, 8_640_000_000_000_000);
        assert_eq!((l.year, l.month0, l.day, l.hour, l.weekday), (275760, 8, 12, 20, 5));
        // Before the zone's first change: its local mean time, +9:18:59.
        let l = local_time_in(&tokyo, -8_640_000_000_000_000);
        assert_eq!((l.year, l.month0, l.day, l.hour, l.minute, l.second), (-271821, 3, 20, 9, 18, 59));
        assert_eq!(former_offset(&tokyo, 8_640_000_000_000_000), 9 * 3_600_000);
        assert_eq!(former_offset(&ny, 8_637_408_000_000_000), -4 * 3_600_000);
    }

    /// The stride of the walk through the years: a day and a bit, so that
    /// every hour of the day comes up, and shorter than `MARGIN_MS`, so that
    /// a stretch found by it, widened by the margin, is all of it.
    const STRIDE: i64 = 86400 + 7 * 3600 + 13 * 60 + 11;

    /// The moments asked about for one zone, in seconds: the years compared
    /// in strides, every clock change of the zone from both sides, and both
    /// ends of every listed stretch.
    fn moments(name: &str, zone: &jiff::tz::TimeZone) -> Vec<i64> {
        let (start, end) = (COMPARED_MS.start / 1000, COMPARED_MS.end / 1000);
        let mut moments = Vec::new();
        let mut at = start + 3 * 3600 + 17;
        while at < end {
            moments.push(at);
            at += STRIDE;
        }
        for change in zone.following(jiff::Timestamp::from_second(start).unwrap()) {
            let at = change.timestamp().as_second();
            if at >= end {
                break;
            }
            for around in [-3600, -1, 0, 1, 3600] {
                moments.push(at + around);
            }
        }
        let second = |t: &str| t.parse::<jiff::Timestamp>().unwrap().as_second();
        for (_, from, until) in READ_DIFFERENTLY.iter().filter(|l| l.0 == name) {
            for outside in [second(from) - 3600, second(from) - 1, second(until), second(until) + 3600] {
                moments.push(outside);
            }
        }
        moments.retain(|at| (start..end).contains(at));
        moments.sort_unstable();
        moments.dedup();
        moments
    }

    fn written(zone: &jiff::tz::TimeZone, second: i64) -> String {
        let l = zone.to_datetime(jiff::Timestamp::from_second(second).unwrap());
        format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02}", l.year(), l.month(), l.day(), l.hour(), l.minute(), l.second())
    }

    /// bun's answers (rs/clock.mjs), started as `slack` is: with the zone in
    /// TZ, in an empty directory.
    fn ask_bun(zone: &str, seconds: &[i64], fresh: bool, directory: &std::path::Path) -> Vec<String> {
        use std::io::Write;
        use std::process::{Command, Stdio};
        let script = concat!(env!("CARGO_MANIFEST_DIR"), "/clock.mjs");
        let mut bun = Command::new("bun")
            .arg(script)
            .current_dir(directory)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", directory)
            .env("TZ", zone)
            .envs(fresh.then_some(("FRESH", "1")))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("this test needs bun on PATH");
        let asked: String = seconds.iter().map(|second| format!("{}\n", second * 1000)).collect();
        // The script reads every question before it answers the first.
        bun.stdin.take().unwrap().write_all(asked.as_bytes()).unwrap();
        let output = bun.wait_with_output().unwrap();
        assert!(output.status.success(), "bun failed for {zone}");
        let answers: Vec<String> = String::from_utf8(output.stdout).unwrap().lines().map(str::to_string).collect();
        assert_eq!(answers.len(), seconds.len(), "{zone}: as many answers as questions");
        answers
    }

    /// What came of comparing one zone with bun.
    struct Found {
        name: String,
        compared: usize,
        /// Moments read differently, with an example.
        differing: Vec<(i64, String)>,
        /// Differences that went away when bun was asked afresh.
        remembered_wrongly: usize,
    }

    fn compare_with_bun(name: &str, directory: &std::path::Path) -> Found {
        let zone = jiff::tz::TimeZone::get(name).unwrap_or_else(|_| panic!("{name}: not read"));
        let seconds = moments(name, &zone);
        let answers = ask_bun(name, &seconds, false, directory);
        let suspects: Vec<i64> = seconds.iter().zip(&answers).filter(|(second, theirs)| written(&zone, **second) != **theirs).map(|(second, _)| *second).collect();
        let again = ask_bun(name, &suspects, true, directory);
        let differing: Vec<(i64, String)> = suspects
            .iter()
            .zip(&again)
            .filter(|(second, theirs)| written(&zone, **second) != **theirs)
            .map(|(second, theirs)| (*second, format!("{} here, {theirs} in bun", written(&zone, *second))))
            .collect();
        Found { name: name.to_string(), compared: seconds.len(), remembered_wrongly: suspects.len() - differing.len(), differing }
    }

    /// Every zone name in jiff's database, against bun (which has to be on
    /// PATH; the one of .bun-version): the local time every 31 hours from
    /// 1970 to 2099, and around every clock change. Where the two differ, the
    /// zone and the stretch of time have to be listed in READ_DIFFERENTLY, so
    /// that every answer of the binary's that is not bun's is known. When this fails
    /// because bun or the `jiff-tzdb` crate has moved to another edition of
    /// the tz database, put the lines it prints into the list. It takes a
    /// minute or two; without bun on PATH (and not on CI) it is skipped.
    #[cfg(unix)]
    #[test]
    fn every_zone_is_read_as_bun_reads_it() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Mutex;
        if std::process::Command::new("bun").arg("--version").output().is_err() {
            assert!(std::env::var_os("CI").is_none(), "bun is not on PATH");
            eprintln!("bun is not on PATH: skipped");
            return;
        }
        let names: Vec<String> = jiff::tz::db().available().map(|name| name.as_str().to_string()).collect();
        assert!(names.len() > 500, "the database has {} zones", names.len());
        let directory = std::env::temp_dir().join(format!("slack-hub-zones-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let next = AtomicUsize::new(0);
        let found: Mutex<Vec<Found>> = Mutex::new(Vec::new());
        std::thread::scope(|scope| {
            for _ in 0..std::thread::available_parallelism().map_or(4, |n| n.get()).min(8) {
                scope.spawn(|| {
                    while let Some(name) = names.get(next.fetch_add(1, Ordering::Relaxed)) {
                        let zone = compare_with_bun(name, &directory);
                        found.lock().unwrap().push(zone);
                    }
                });
            }
        });
        let _ = std::fs::remove_dir_all(&directory);

        let mut found = found.into_inner().unwrap();
        found.sort_by(|a, b| a.name.cmp(&b.name));
        let compared: usize = found.iter().map(|zone| zone.compared).sum();
        let remembered: usize = found.iter().map(|zone| zone.remembered_wrongly).sum();
        println!("{} zones, {compared} local times compared with bun ({remembered} read right only when asked afresh)", found.len());
        assert!(found.len() == names.len() && compared > 10_000_000, "too little was compared: {} zones, {compared} answers", found.len());
        for zone in &found {
            if zone.differing.is_empty() && READ_DIFFERENTLY.iter().any(|l| l.0 == zone.name) {
                println!("{} is listed as read differently, but this bun agrees on it everywhere", zone.name);
            }
        }
        let mut wrong = Vec::new();
        for zone in &found {
            // Moments that differ less than 400 days apart are one stretch:
            // a difference that comes back every winter is one line.
            let mut stretches: Vec<(i64, i64, &str, bool)> = Vec::new();
            for (at, example) in &zone.differing {
                // As listed_in reads the list: with the margin around each stretch.
                let covered = listed_in(READ_DIFFERENTLY, &zone.name, at * 1000);
                match stretches.last_mut() {
                    Some((_, until, _, all_covered)) if at - *until <= 400 * 86400 => {
                        *until = at + 1;
                        *all_covered &= covered;
                    }
                    _ => stretches.push((*at, at + 1, example.as_str(), covered)),
                }
            }
            for (from, until, example, covered) in stretches {
                if !covered {
                    let iso = |s: i64| jiff::Timestamp::from_second(s).unwrap().to_string();
                    wrong.push(format!("    (\"{}\", \"{}\", \"{}\"), // e.g. {example}", zone.name, iso(from), iso(until)));
                }
            }
        }
        assert!(wrong.is_empty(), "bun reads these differently, and they are not listed in READ_DIFFERENTLY:\n{}", wrong.join("\n"));
        // On macOS the binary answers only where the system's edition of the
        // data is one that was compared.
        #[cfg(target_os = "macos")]
        {
            let edition = system_edition();
            println!("bun's time zone data here: edition {}", edition.as_deref().unwrap_or("unknown"));
            match edition {
                Some(edition) => assert!(
                    MACOS_EDITIONS_COMPARED.contains(&edition.as_str()),
                    "every zone agrees with edition {edition} of the time zone data, which this Mac's ICU reads: add {edition:?} to MACOS_EDITIONS_COMPARED"
                ),
                None => panic!("the edition of this Mac's time zone data cannot be told (/var/db/timezone/icutz)"),
            }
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
        assert_eq!(zone(&info("Eastern Standard Time", 300), Some("CA")), "America/Toronto");
        assert_eq!(zone(&info("Eastern Standard Time", 300), None), "America/New_York");
        assert_eq!(zone(&info("Tokyo Standard Time", -540), Some("JP")), "Asia/Tokyo");
        // An empty key (some remote desktop sessions), or one windowsZones
        // lacks: ICU searches the registry by the localized name; here the
        // zone of the bias, UTC for one of no whole hours.
        assert_eq!(zone(&info("", 300), Some("US")), "Etc/GMT+5");
        assert_eq!(zone(&info("Mars Standard Time", 0), None), "Etc/UTC");
        assert_eq!(zone(&info("Mars Standard Time", -330), None), "Etc/UTC");

        // Daylight saving time turned off: Windows clears both dates.
        let off = |key, bias| WindowsZoneInfo { dst_disabled: true, standard_date: [0; 8], daylight_date: [0; 8], ..info(key, bias) };
        assert_eq!(zone(&off("Eastern Standard Time", 300), Some("US")), "Etc/GMT+5");
        assert_eq!(zone(&off("Tokyo Standard Time", -540), Some("JP")), "Etc/GMT-9");
        assert_eq!(zone(&off("GMT Standard Time", 0), Some("GB")), "Etc/UTC");
        // No Etc/GMT zone for half hours: the key's zone.
        assert_eq!(zone(&off("India Standard Time", -330), Some("IN")), "Asia/Calcutta");
        // Turned off but with the dates still set: not off to the Control Panel.
        let half = WindowsZoneInfo { dst_disabled: true, daylight_date: [0, 11, 0, 1, 2, 0, 0, 0], ..info("Eastern Standard Time", 300) };
        assert_eq!(zone(&half, Some("US")), "America/New_York");
        // No key, dates set alike: off.
        let keyless = WindowsZoneInfo { dst_disabled: true, daylight_date: [0, 11, 0, 1, 2, 0, 0, 0], ..info("", 300) };
        assert_eq!(zone(&keyless, None), "Etc/GMT+5");
    }

    /// Every zone ICU can find on Windows has a name bun gives (tznames.rs)
    /// and rules in jiff's tz database, but those where jiff's rules are not
    /// ICU's, and Africa/Monrovia (Liberia, under `Greenwich Standard Time`):
    /// its 1970 offset, −00:44:30, is no whole number of minutes, so
    /// rs/tz.gen.mjs keeps no row for it and the binary names it as jiff does.
    #[test]
    fn windows_zones_are_named() {
        let named = |z: &str| canonical_in(&crate::tznames::LOCAL_ZONE, z).map(|n| (n, jiff::tz::TimeZone::get(n).is_ok()));
        let mut from_icu: Vec<String> = WINDOWS_ZONES.iter().map(|r| r.2.to_string()).collect();
        // With daylight saving time off: Bias runs from UTC+14:00 to UTC-12:00.
        for hours in -14..=12 {
            let off = WindowsZoneInfo { dst_disabled: true, standard_date: [0; 8], daylight_date: [0; 8], ..info("UTC", hours * 60) };
            from_icu.push(windows_zone(&off, None));
        }
        for z in &from_icu {
            match named(z) {
                Some((name, true)) => assert!(!name.is_empty()),
                Some((name, false)) => panic!("{z} → {name}: not in jiff"),
                None => {
                    assert_eq!(z, "Africa/Monrovia", "{z}: not in tznames.rs");
                    assert_eq!(named_in(&crate::tznames::LOCAL_ZONE, z), Some("Africa/Monrovia"));
                }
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
            let tz = jiff_zone(zone);
            for (t, w) in T.iter().zip(rows) {
                let l = local_time_in(&tz, *t);
                let got = [l.year, l.month0 as i32, l.day as i32, l.weekday as i32, l.hour as i32, l.minute as i32, l.second as i32];
                assert_eq!(got, w, "{zone} {t}");
            }
        }
        // `Date.parse` of a local time (TZ=America/New_York): bun 1.4.5.
        let ny = jiff_zone("America/New_York");
        let wall_ms_in = |tz: &jiff::tz::TimeZone, w: i64| (w - former_offset(tz, w)) as f64;
        let wall = |s: &str| s.parse::<jiff::civil::DateTime>().unwrap().to_zoned_datetime(jiff::tz::TimeZone::UTC).unwrap().timestamp().as_millisecond();
        assert_eq!(wall_ms_in(&ny, wall("2024-03-10T01:30")), 1_710_052_200_000.0);
        assert_eq!(wall_ms_in(&ny, wall("2024-03-10T03:30")), 1_710_055_800_000.0);
        assert_eq!(wall_ms_in(&ny, wall("2024-11-03T00:30")), 1_730_608_200_000.0);
        assert_eq!(wall_ms_in(&ny, wall("2026-07-01T12:00")), 1_782_921_600_000.0);
        // The gap: the offset before it (2:30 is 3:30 EDT); the fold: the
        // earlier one (1:30 EDT), as bun 1.4.4 reads them.
        assert_eq!(wall_ms_in(&ny, wall("2024-03-10T02:30")), 1_710_055_800_000.0);
        assert_eq!(wall_ms_in(&ny, wall("2024-11-03T01:30")), 1_730_611_800_000.0);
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
            let tz = jiff_zone(name);
            let local: Vec<_> = T.iter().map(|t| {
                let l = local_time_in(&tz, *t);
                serde_json::json!([l.year, l.month0, l.day, l.weekday, l.hour, l.minute, l.second])
            }).collect();
            serde_json::json!({ "z": name, "local": local })
        };
        let Some(system) = bun(None) else {
            assert!(std::env::var_os("CI").is_none(), "bun is not on PATH");
            eprintln!("bun is not on PATH: skipped");
            return;
        };
        let name = system_zone();
        eprintln!("system zone: {name}");
        assert_eq!(system["z"], name);
        // Away from the stretches bun reads otherwise, it answers as bun does.
        let vouched = |v: &serde_json::Value| -> serde_json::Value {
            let local: Vec<_> = v["local"].as_array().unwrap().iter().zip(T).filter(|(_, t)| !listed_in(READ_DIFFERENTLY, name, *t)).map(|(l, _)| l.clone()).collect();
            serde_json::json!(local)
        };
        assert_eq!(vouched(&ours(name)), vouched(&system));
        for tz in ["Asia/Tokyo", "Asia/Calcutta", "US/Pacific", "Europe/Kiev", "EST5EDT", "UTC", "Etc/GMT+5"] {
            let name = startup_zone(Some(tz));
            assert_eq!(ours(name), bun(Some(tz)).unwrap(), "TZ={tz}");
        }
    }
}
