//! The Slack desktop app, as ts/slack-app.ts reads it: the sessions in its
//! local storage, and on macOS the `d` cookie of its own cookie database,
//! decrypted with the Keychain's "Slack Safe Storage" password.

use super::scan::{self, Session};
use super::{exists, join, Cell, Fault, Platform, PLATFORM};
use crate::config::Config;
use std::path::Path;

/// leveldbPaths: where each platform's Slack app keeps its local storage.
fn leveldb_paths(cfg: &Config) -> Result<Vec<String>, Fault> {
    let home = super::home(cfg);
    Ok(match PLATFORM {
        Platform::Mac => vec![join(&[&home, "Library", "Application Support", "Slack", "Local Storage", "leveldb"])],
        Platform::Linux => vec![
            join(&[&home, ".config", "Slack", "Local Storage", "leveldb"]),
            join(&[&home, "snap", "slack", "current", ".config", "Slack", "Local Storage", "leveldb"]),
            join(&[&home, ".var", "app", "com.slack.Slack", "config", "Slack", "Local Storage", "leveldb"]),
        ],
        Platform::Windows => {
            let app_data = cfg.env.get("APPDATA").map(str::to_string).unwrap_or_else(|| join(&[&home, "AppData", "Roaming"]));
            vec![join(&[&app_data, "Slack", "Local Storage", "leveldb"])]
        }
        // `Unsupported platform: ${process.platform}`, in Node's names.
        Platform::Other => {
            let os = match std::env::consts::OS {
                "solaris" | "illumos" => "sunos",
                os => os,
            };
            return Err(Fault::Throw(format!("Unsupported platform: {os}")));
        }
    })
}

/// The error extractSessions throws when no path exists.
pub const NOT_FOUND: &str = "Slack desktop app LevelDB not found";

/// extractSessions(): the desktop app's sessions, each with the app's
/// cookie on macOS.
pub fn extract_sessions(cfg: &Config) -> Result<Vec<Session>, Fault> {
    let paths = leveldb_paths(cfg)?;
    let Some(db) = paths.iter().find(|p| exists(Path::new(p))) else {
        return Err(Fault::Throw(format!(
            "{NOT_FOUND} at:\n  {}\nIs Slack installed and opened at least once?",
            paths.join("\n  ")
        )));
    };
    let mut sessions = scan::scan(Path::new(db))?;
    if let Some(xoxd) = extract_xoxd(cfg).filter(|c| !c.is_empty()) {
        for s in &mut sessions {
            s.cookie = Some(xoxd.clone());
        }
    }
    Ok(sessions)
}

/// extractXoxd: macOS only. Whatever the v10 value decrypts to, as text.
fn extract_xoxd(cfg: &Config) -> Option<String> {
    if PLATFORM != Platform::Mac {
        return None;
    }
    let db = join(&[&super::home(cfg), "Library", "Application Support", "Slack", "Cookies"]);
    if !exists(Path::new(&db)) {
        return None;
    }
    let pw = super::exec_sh(cfg, r#"security find-generic-password -w -s "Slack Safe Storage" -a "Slack Key""#)?;
    let key = super::chrome_key(super::trim_end(&pw), 1003);
    let row = super::first_row(Path::new(&db), "SELECT encrypted_value FROM cookies WHERE name='d' AND host_key LIKE '%slack%'", 1).ok()??;
    let enc = match &row[0] {
        Cell::Blob(b) => b.clone(),
        Cell::Text(s) => s.as_bytes().to_vec(),
        _ => return None,
    };
    if enc.len() < 35 || &enc[..3] != b"v10" {
        return None;
    }
    let plain = super::aes_128_cbc_decrypt(&key, &enc[19..35], &enc[35..])?;
    Some(String::from_utf8_lossy(&plain).into_owned())
}
