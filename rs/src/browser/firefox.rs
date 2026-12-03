//! Firefox, as ts/slack-app.ts reads it: each profiles folder of the
//! platform, profiles.ini for the profiles' names, and the plaintext `d`
//! cookie of slack.com in each profile's cookies.sqlite.

use super::{dirname, exists, join, Cell, Fault, Platform, TempDir, PLATFORM};
use crate::config::Config;
use crate::js;
use std::path::Path;

/// ts/slack-app.ts FirefoxCookieCandidate.
#[derive(Clone, Debug, PartialEq)]
pub struct Candidate {
    pub profile_dir: String,
    pub profile_name: String,
    pub cookie: String,
}

/// firefoxProfilesDirs.
fn profiles_dirs(cfg: &Config) -> Vec<String> {
    let home = super::home(cfg);
    match PLATFORM {
        Platform::Mac => vec![join(&[&home, "Library", "Application Support", "Firefox", "Profiles"])],
        Platform::Linux => vec![
            join(&[&home, ".mozilla", "firefox"]),
            join(&[&home, "snap", "firefox", "common", ".mozilla", "firefox"]),
            join(&[&home, ".var", "app", "org.mozilla.firefox", ".mozilla", "firefox"]),
        ],
        Platform::Windows => {
            let app_data = cfg.env.get("APPDATA").map(str::to_string).unwrap_or_else(|| join(&[&home, "AppData", "Roaming"]));
            vec![join(&[&app_data, "Mozilla", "Firefox", "Profiles"])]
        }
        Platform::Other => Vec::new(),
    }
}

/// firefoxProfileNames: profile folder → name, from the profiles.ini in the
/// folder or the one above it. A name JavaScript objects already answer to
/// (`__proto__`, `constructor`, …) is not read here.
fn profile_names(profiles_dir: &str) -> Result<Vec<(String, String)>, Fault> {
    let local = join(&[profiles_dir, "profiles.ini"]);
    let ini = if exists(Path::new(&local)) { local } else { join(&[&dirname(profiles_dir), "profiles.ini"]) };
    let mut map: Vec<(String, String)> = Vec::new();
    if !exists(Path::new(&ini)) {
        return Ok(map);
    }
    let Ok(bytes) = std::fs::read(&ini) else { return Ok(map) };
    let text = String::from_utf8_lossy(&bytes);
    let (mut name, mut path) = (String::new(), String::new());
    for line in text.split('\n') {
        let t = js::trim(line);
        if t.starts_with('[') {
            name.clear();
            path.clear();
            continue;
        }
        let Some(eq) = t.find('=') else { continue };
        let key = js::trim(&t[..eq]);
        let val = js::trim(&t[eq + 1..]);
        // `key.toLowerCase()` is "name" or "path" only for those letters in
        // either case: nothing outside ASCII lowers to them.
        if key.eq_ignore_ascii_case("name") {
            name = val.to_string();
        }
        if key.eq_ignore_ascii_case("path") {
            path = val.rsplit(['\\', '/']).next().unwrap_or(val).to_string();
        }
        if !name.is_empty() && !path.is_empty() {
            if crate::profiles_write::proto_key(&path) {
                return Err(Fault::HandBack);
            }
            match map.iter_mut().find(|(k, _)| *k == path) {
                Some(slot) => slot.1 = name.clone(),
                None => map.push((path.clone(), name.clone())),
            }
            name.clear();
            path.clear();
        }
    }
    Ok(map)
}

const COOKIE_SQL: &str = "SELECT value FROM moz_cookies WHERE name='d' AND (host='slack.com' OR host LIKE '%.slack.com') LIMIT 1";

/// discoverFirefoxCookies: every profile with a slack.com `d` cookie that is
/// an `xoxd-` value.
pub fn discover_cookies(cfg: &Config) -> Result<Vec<Candidate>, Fault> {
    let mut candidates = Vec::new();
    for profiles_dir in profiles_dirs(cfg).into_iter().filter(|d| exists(Path::new(d))) {
        let names = profile_names(&profiles_dir)?;
        let dirs = match super::read_dir(Path::new(&profiles_dir)) {
            Ok(d) => d,
            Err(Fault::Throw(_)) => continue,
            Err(Fault::HandBack) => return Err(Fault::HandBack),
        };
        for profile_dir in dirs {
            let db = join(&[&profiles_dir, &profile_dir, "cookies.sqlite"]);
            if !exists(Path::new(&db)) {
                continue;
            }
            let tmp = TempDir::new("slack-firefox-cookies-")?;
            let copy = tmp.path().join("cookies.sqlite");
            if super::copy_file(Path::new(&db), &copy).is_err() {
                continue;
            }
            let Ok(Some(row)) = super::first_row(&copy, COOKIE_SQL, 1) else { continue };
            let Cell::Text(cookie) = &row[0] else { continue };
            if !cookie.starts_with("xoxd-") {
                continue;
            }
            let profile_name = match names.iter().find(|(k, _)| *k == profile_dir) {
                Some((_, n)) => n.clone(),
                None if crate::profiles_write::proto_key(&profile_dir) => return Err(Fault::HandBack),
                None => profile_dir.clone(),
            };
            candidates.push(Candidate { profile_dir, profile_name, cookie: cookie.clone() });
        }
    }
    Ok(candidates)
}
