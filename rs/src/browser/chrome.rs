//! Chrome, as ts/slack-app.ts reads it: the profiles of the user data folder
//! ("Default", then each "Profile …" in the order the system lists them),
//! the account and nickname `Local State` gives them, the Slack sessions in
//! each profile's local storage, and the `d` cookie of slack.com in each
//! profile's cookie database, decrypted.

use super::scan::{self, Session};
use super::{exists, join, Cell, Fault, Platform, TempDir, PLATFORM};
use crate::config::Config;
use crate::js;
use serde_json::Value;
use std::path::Path;

/// chromeUserDataDir: macOS' and Linux's; on Windows (and elsewhere) the
/// TypeScript has none, so it never finds a session there.
pub fn user_data_dir(cfg: &Config) -> String {
    let home = super::home(cfg);
    match PLATFORM {
        Platform::Mac => join(&[&home, "Library", "Application Support", "Google", "Chrome"]),
        Platform::Linux => {
            let config = cfg.env.get("XDG_CONFIG_HOME").map(str::to_string).unwrap_or_else(|| join(&[&home, ".config"]));
            join(&[&config, "google-chrome"])
        }
        _ => String::new(),
    }
}

/// `["Default", ...readdirSync(dir).filter((d) => d.startsWith("Profile "))]`.
fn profile_dirs(user_data: &str) -> Result<Vec<String>, Fault> {
    let mut dirs = vec!["Default".to_string()];
    dirs.extend(super::read_dir(Path::new(user_data))?.into_iter().filter(|d| d.starts_with("Profile ")));
    Ok(dirs)
}

/// `JSON.parse(readFileSync(path, "utf8"))` inside a try: `None` where it
/// throws. A lone surrogate in it is printed as bun prints one: U+FFFD.
fn read_json(path: &str) -> Option<Value> {
    let bytes = std::fs::read(path).ok()?;
    super::js_json_parse(&String::from_utf8_lossy(&bytes), &|_| "\u{FFFD}".to_string())
}

/// A field as the label code uses it: a falsy value is "", anything else
/// as a template literal writes it.
fn text_field(v: Option<&Value>) -> String {
    if js::truthy(v) { js::to_string(v) } else { String::new() }
}

/// `localState.profile?.info_cache?.[profileDir]`.
fn info<'a>(local_state: Option<&'a Value>, profile_dir: &str) -> Option<&'a Value> {
    js::get(js::get(js::get(local_state, "profile"), "info_cache"), profile_dir)
}

fn local_state(user_data: &str) -> Option<Value> {
    read_json(&join(&[user_data, "Local State"]))
}

/// chromeProfileEmail: the account email (`email || undefined`), if
/// `Local State` has one: the value as it is there.
fn profile_email(user_data: &str, profile_dir: &str) -> Option<Value> {
    let state = local_state(user_data);
    js::get(info(state.as_ref(), profile_dir), "user_name").filter(|v| js::truthy(Some(v))).cloned()
}

/// chromeProfileName: "nickname (email)", either alone, else the folder's name.
pub fn profile_name(user_data: &str, profile_dir: &str) -> String {
    let label = |name: String, email: String| -> String {
        if !name.is_empty() && !email.is_empty() {
            format!("{name} ({email})")
        } else if !name.is_empty() {
            name
        } else if !email.is_empty() {
            email
        } else {
            profile_dir.to_string()
        }
    };
    let state = local_state(user_data);
    if let Some(info @ Value::Object(_)) = info(state.as_ref(), profile_dir) {
        let (name, email) = (text_field(info.get("name")), text_field(info.get("user_name")));
        if !name.is_empty() || !email.is_empty() {
            return label(name, email);
        }
    }
    let Some(prefs) = read_json(&join(&[user_data, profile_dir, "Preferences"])) else { return profile_dir.to_string() };
    // `prefs.profile` throws on null: the catch's answer.
    if prefs.is_null() {
        return profile_dir.to_string();
    }
    let profile = js::get(Some(&prefs), "profile");
    label(text_field(js::get(profile, "name")), text_field(js::get(profile, "user_name")))
}

/// ts/slack-app.ts ChromeSessionProfile.
pub struct SessionProfile {
    pub profile_dir: String,
    /// The email as Local State has it (text, as a template writes it, in
    /// `email`), for the identity saved.
    pub email_value: Option<Value>,
    pub email: Option<String>,
    pub label: String,
    pub sessions: Vec<Session>,
}

impl SessionProfile {
    /// `p.email ?? p.label`.
    pub fn email_or_label(&self) -> &str {
        self.email.as_deref().unwrap_or(&self.label)
    }

    /// `p.email === key`.
    pub fn email_is(&self, key: &str) -> bool {
        matches!(&self.email_value, Some(Value::String(e)) if e == key)
    }

    /// `p.email ?? p.label`, as it is.
    pub fn identity(&self) -> Value {
        self.email_value.clone().unwrap_or_else(|| Value::String(self.label.clone()))
    }
}

/// discoverChromeSessions: the profiles whose local storage holds a Slack
/// session.
pub fn discover_sessions(cfg: &Config) -> Result<Vec<SessionProfile>, Fault> {
    let user_data = user_data_dir(cfg);
    if user_data.is_empty() || !exists(Path::new(&user_data)) {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for profile_dir in profile_dirs(&user_data)? {
        let sessions = scan::scan(Path::new(&join(&[&user_data, &profile_dir, "Local Storage", "leveldb"])))?;
        if sessions.is_empty() {
            continue;
        }
        let email_value = profile_email(&user_data, &profile_dir);
        let email = email_value.as_ref().map(|v| js::to_string(Some(v)));
        let label = profile_name(&user_data, &profile_dir);
        out.push(SessionProfile { profile_dir, email_value, email, label, sessions });
    }
    Ok(out)
}

/// ts/slack-app.ts ChromeCookieCandidate.
#[derive(Clone, Debug, PartialEq)]
pub struct Candidate {
    pub profile_dir: String,
    pub profile_name: String,
    pub cookie: String,
}

/// ts/slack-app.ts ChromeDiscoveryResult.
pub struct Discovery {
    pub candidates: Vec<Candidate>,
    pub total_profiles: usize,
}

/// `Buffer#toString("utf8")`.
fn utf8(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

/// decryptV10Cookie: AES-128-CBC with a 16-space IV over everything after
/// the version (older Chrome), and with `allow_embedded` (macOS) the IV and
/// text after a 16-byte prefix (newer). A value is an `xoxd-` cookie, bare
/// or after the SHA-256 of the cookie's host.
fn decrypt_v10(enc: &[u8], key: &[u8; 16], host_key: Option<&[u8]>, allow_embedded: bool) -> Option<String> {
    let try_decrypt = |iv: &[u8], ct: &[u8]| -> Option<String> {
        let result = super::aes_128_cbc_decrypt(key, iv, ct)?;
        if result.starts_with(b"xoxd-") {
            return Some(utf8(&result));
        }
        if result.len() >= 37 {
            // `createHash("sha256").update(hostKey)` throws for a key that is
            // neither text nor bytes: the catch's undefined.
            let hash = super::sha256(host_key?);
            if result[..32] == hash {
                let value = utf8(&result[32..]);
                if value.starts_with("xoxd-") {
                    return Some(value);
                }
            }
        }
        None
    };
    try_decrypt(&[b' '; 16], enc.get(3..).unwrap_or(&[])).or_else(|| {
        if allow_embedded && enc.len() >= 35 {
            try_decrypt(&enc[19..35], &enc[35..])
        } else {
            None
        }
    })
}

/// The macOS Keychain's "Chrome Safe Storage" password, as `security` prints
/// it.
fn mac_chrome_password(cfg: &Config) -> Option<String> {
    super::exec_sh(cfg, r#"security find-generic-password -a Chrome -s "Chrome Safe Storage" -w"#).map(|s| super::trim_end(&s).to_string())
}

/// linuxChromePassword: the GNOME keyring's Chrome password, via secret-tool.
fn linux_chrome_password(cfg: &Config) -> Option<String> {
    let out = super::exec_file(cfg, "secret-tool", &["lookup", "application", "chrome"])?;
    let p = super::trim_end(&out);
    (!p.is_empty()).then(|| p.to_string())
}

const COOKIE_SQL: &str = "SELECT encrypted_value, value, host_key FROM cookies WHERE name='d' AND (host_key='slack.com' OR host_key LIKE '%.slack.com') LIMIT 1";

/// What one profile's cookie database gave.
enum Found {
    Cookie(String),
    Nothing,
    MissingKey,
}

/// `Buffer.from(x)` for a column value: bytes for a blob or text, else the
/// TypeError the TypeScript catches (`None`).
fn bytes_of(c: &Cell) -> Option<Vec<u8>> {
    match c {
        Cell::Blob(b) => Some(b.clone()),
        Cell::Text(s) => Some(s.as_bytes().to_vec()),
        _ => None,
    }
}

/// discoverChromeCookies: the decrypted `d` cookie of every profile that has
/// one. A v20 (app-bound) cookie, or on macOS any but v10, is an error.
pub fn discover_cookies(cfg: &Config) -> Result<Discovery, Fault> {
    let none = || Ok(Discovery { candidates: Vec::new(), total_profiles: 0 });
    if !matches!(PLATFORM, Platform::Mac | Platform::Linux) {
        return none();
    }
    let user_data = user_data_dir(cfg);
    if !exists(Path::new(&user_data)) {
        return none();
    }
    let mac_key = if PLATFORM == Platform::Mac {
        match mac_chrome_password(cfg) {
            Some(pw) if !pw.is_empty() => Some(super::chrome_key(&pw, 1003)),
            _ => return none(),
        }
    } else {
        None
    };
    let dirs = profile_dirs(&user_data)?;
    let mut candidates = Vec::new();
    let mut v11_key: Option<[u8; 16]> = None;
    let mut missing_key = false;
    for profile_dir in &dirs {
        let Some(db) = [join(&[&user_data, profile_dir, "Network", "Cookies"]), join(&[&user_data, profile_dir, "Cookies"])]
            .into_iter()
            .find(|p| exists(Path::new(p)))
        else {
            continue;
        };
        let tmp = TempDir::new("slack-chrome-cookies-")?;
        let copy = tmp.path().join("Cookies");
        let row = (|| {
            super::copy_file(Path::new(&db), &copy).ok()?;
            let wal = format!("{db}-wal");
            if exists(Path::new(&wal)) {
                super::copy_file(Path::new(&wal), &tmp.path().join("Cookies-wal")).ok()?;
            }
            super::first_row(&copy, COOKIE_SQL, 3).ok()
        })();
        let Some(Some(row)) = row else { continue };
        let Some(enc) = bytes_of(&row[0]) else { continue };
        let prefix = enc.get(..3).unwrap_or(&enc);
        if prefix == b"v20" {
            return Err(Fault::Throw("Chrome cookie uses unsupported v20 app-bound encryption.".into()));
        }
        let host = bytes_of(&row[2]);
        let found = if PLATFORM == Platform::Linux {
            if enc.is_empty() {
                match &row[1] {
                    Cell::Text(v) if v.starts_with("xoxd-") => Found::Cookie(v.clone()),
                    Cell::Null | Cell::Text(_) => Found::Nothing,
                    // `.startsWith` of a number or bytes: a TypeError, caught.
                    _ => continue,
                }
            } else if prefix == b"v10" {
                decrypt_v10(&enc, &super::chrome_key("peanuts", 1), host.as_deref(), false).map_or(Found::Nothing, Found::Cookie)
            } else if prefix == b"v11" {
                if v11_key.is_none() {
                    v11_key = linux_chrome_password(cfg).map(|p| super::chrome_key(&p, 1));
                }
                match &v11_key {
                    Some(k) => decrypt_v10(&enc, k, host.as_deref(), false).map_or(Found::Nothing, Found::Cookie),
                    None => Found::MissingKey,
                }
            } else {
                Found::Nothing
            }
        } else if prefix == b"v10" {
            let key = mac_key.as_ref().expect("set above on macOS");
            decrypt_v10(&enc, key, host.as_deref(), true).map_or(Found::Nothing, Found::Cookie)
        } else {
            return Err(Fault::Throw("Unknown cookie encryption prefix.".into()));
        };
        match found {
            Found::Cookie(cookie) if !cookie.is_empty() => {
                candidates.push(Candidate { profile_dir: profile_dir.clone(), profile_name: profile_name(&user_data, profile_dir), cookie });
            }
            Found::MissingKey => missing_key = true,
            _ => {}
        }
    }
    if missing_key && candidates.is_empty() {
        return Err(Fault::Throw(
            "Chrome v11 cookie key is unavailable. Install secret-tool and unlock the GNOME keyring, or use slack auth firefox.".into(),
        ));
    }
    Ok(Discovery { candidates, total_profiles: dirs.len() })
}

/// extractChromeSessions (Linux only): every profile's sessions, each with
/// its profile's cookie when there is one. A workspace in two profiles is
/// an error.
pub fn extract_sessions(cfg: &Config) -> Result<Vec<Session>, Fault> {
    if PLATFORM != Platform::Linux {
        return Err(Fault::Throw("Chrome session import is currently supported on Linux only.".into()));
    }
    let user_data = user_data_dir(cfg);
    if !exists(Path::new(&user_data)) {
        return Err(Fault::Throw("Chrome profile directory was not found.".into()));
    }
    let cookies = discover_cookies(cfg)?.candidates;
    let mut sessions: Vec<Session> = Vec::new();
    for profile_dir in profile_dirs(&user_data)? {
        let leveldb = join(&[&user_data, &profile_dir, "Local Storage", "leveldb"]);
        if !exists(Path::new(&leveldb)) {
            continue;
        }
        let Ok(found) = scan::scan(Path::new(&leveldb)) else { continue };
        // A Map from profile to cookie: the last candidate of a profile wins.
        let cookie = cookies.iter().rev().find(|c| c.profile_dir == profile_dir).map(|c| c.cookie.clone());
        for mut session in found {
            if sessions.iter().any(|s| s.team_id == session.team_id) {
                return Err(Fault::Throw("More than one Chrome profile has a token for the same workspace. Select one browser profile first.".into()));
            }
            if let Some(c) = cookie.clone().filter(|c| !c.is_empty()) {
                session.cookie = Some(c);
            }
            sessions.push(session);
        }
    }
    Ok(sessions)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browser::tests::unhex;

    #[test]
    fn v10_layouts() {
        let key = crate::browser::chrome_key("peanuts", 1);
        // "v10" + AES-CBC(" "*16 IV) of "xoxd-abc", from node.
        let mut enc = b"v10".to_vec();
        enc.extend(unhex("5b2096ce2c0a4770e8dede15db828ef3"));
        assert_eq!(decrypt_v10(&enc, &key, Some(b"slack.com"), false).as_deref(), Some("xoxd-abc"));
        assert_eq!(decrypt_v10(b"v10", &key, Some(b"slack.com"), false), None);
        assert_eq!(decrypt_v10(b"v10garbagegarbage", &key, None, true), None);
    }
}
