//! `Intl.DateTimeFormat().resolvedOptions().timeZone`: the local time zone
//! as bun names it. bun reads TZ when it starts and gives ICU's canonical
//! name (`Asia/Calcutta` → `Asia/Kolkata`, `Etc/UTC` → `UTC`), or, without
//! TZ, the zone /etc/localtime links to. rs/src/tznames.rs holds bun's answer
//! for every name it was asked about (rs/tz.gen.mjs); anything else is handed
//! back.

use crate::config::{Config, HandBack};
use crate::tznames::LOCAL_ZONE;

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_as_bun_gives_them() {
        assert!(LOCAL_ZONE.windows(2).all(|w| w[0].0 < w[1].0));
        assert_eq!(canonical("Asia/Tokyo"), Some("Asia/Tokyo"));
        assert_eq!(canonical("Etc/UTC"), Some("UTC"));
        assert_eq!(canonical("GMT"), Some("UTC"));
        #[cfg(not(target_os = "macos"))]
        assert_eq!(canonical("Asia/Calcutta"), Some("Asia/Kolkata"));
        #[cfg(target_os = "macos")]
        assert_eq!(canonical("Asia/Calcutta"), Some("Asia/Calcutta"));
        assert_eq!(canonical("asia/tokyo"), None);
        assert_eq!(canonical(":Asia/Tokyo"), None);
        assert_eq!(canonical(""), None);
    }
}
