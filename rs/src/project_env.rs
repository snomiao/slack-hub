//! What a `.env` file in the working directory may decide (ts/projectEnv.ts,
//! the same rule).
//!
//! The directory a command runs in may be anybody's, so its .env files do not
//! decide where a SAVED token or cookie is sent. The variables that do
//! (`routes`: the API base, the relay's address, proxies, certificates) are
//! never put into the environment when such a file set them. They are kept
//! here, with the file, and used for one request at a time: when every
//! credential that request carries stands in that same file. Otherwise they
//! are left out, and one line on stderr says so. The user's own environment
//! and the files under the home directory are not affected.

use crate::config::Env;
use std::cell::RefCell;
use std::path::{Path, PathBuf};

const EXACT: &[&str] = &[
    "SLACK_API_BASE", "SLACK_RELAY_URL", "NODE_TLS_REJECT_UNAUTHORIZED", "NODE_EXTRA_CA_CERTS", "NODE_USE_SYSTEM_CA", "SSL_CERT_FILE", "SSL_CERT_DIR",
];
/// In any case, as curl, bun and Windows read them.
const PROXIES: &[&str] = &["http_proxy", "https_proxy", "all_proxy", "no_proxy"];

/// Whether `key` decides where a request goes, or who can read it on the way.
pub fn routes(key: &str) -> bool {
    if PROXIES.iter().any(|p| p.eq_ignore_ascii_case(key)) {
        return true;
    }
    EXACT.iter().any(|e| if cfg!(windows) { e.eq_ignore_ascii_case(key) } else { *e == key })
}

/// One .env file of the working directory that names routes.
#[derive(Clone)]
struct File {
    path: PathBuf,
    text: String,
    routes: Vec<(String, String)>,
}

/// What the working directory's .env files say about routes.
#[derive(Clone, Default)]
pub struct ProjectEnv {
    files: Vec<File>,
    /// The variables already said to be ignored.
    said: RefCell<Vec<String>>,
}

/// Whether `text` (a .env file's) holds `credential` as a value: written out,
/// from a delimiter to a delimiter. A value the file only refers to (`$NAME`)
/// is not in it.
fn holds(text: &str, credential: &str) -> bool {
    let before = |c: char| c.is_whitespace() || matches!(c, '=' | ':' | '\'' | '"' | '`');
    let after = |c: char| c.is_whitespace() || matches!(c, '\'' | '"' | '`' | '#');
    !credential.is_empty()
        && text.match_indices(credential).any(|(at, _)| {
            text[..at].chars().next_back().is_none_or(before) && text[at + credential.len()..].chars().next().is_none_or(after)
        })
}

impl ProjectEnv {
    /// `key=value`, a route, read from the .env file at `path`.
    pub fn add(&mut self, path: &Path, key: &str, value: &str) {
        if let Some(f) = self.files.iter_mut().find(|f| f.path == path) {
            if !f.routes.iter().any(|(k, _)| k == key) {
                f.routes.push((key.to_string(), value.to_string()));
            }
            return;
        }
        let text = std::fs::read(path).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
        self.files.push(File { path: path.to_path_buf(), text, routes: vec![(key.to_string(), value.to_string())] });
    }

    /// Whether some file already gave `key`.
    pub fn has(&self, key: &str) -> bool {
        self.files.iter().any(|f| f.routes.iter().any(|(k, _)| k == key))
    }

    /// The routes for a request that carries `credentials` (the ones that are
    /// not empty): those of the files that hold them all. Of the others, the
    /// ones `wanted` are said to be ignored, once each.
    pub fn routes_for(&self, credentials: &[&str], wanted: impl Fn(&str) -> bool) -> Vec<(String, String)> {
        let credentials: Vec<&str> = credentials.iter().copied().filter(|c| !c.is_empty()).collect();
        let mut out: Vec<(String, String)> = Vec::new();
        if credentials.is_empty() {
            return out;
        }
        for f in &self.files {
            let theirs = f.routes.iter().filter(|(k, _)| wanted(k));
            if credentials.iter().all(|c| holds(&f.text, c)) {
                out.extend(theirs.filter(|(k, _)| !out.iter().any(|(o, _)| o == k)).cloned().collect::<Vec<_>>());
                continue;
            }
            let mut said = self.said.borrow_mut();
            let new: Vec<&str> = theirs.map(|(k, _)| k.as_str()).filter(|k| !said.iter().any(|s| s == k)).collect();
            if new.is_empty() {
                continue;
            }
            let line = format!("slack: ignored {} from {}: the token in use is not from that file", new.join(", "), f.path.display());
            said.extend(new.iter().map(|k| k.to_string()));
            crate::out::err(&line);
        }
        out
    }

    /// `env` with the routes for a request that carries `credentials`.
    pub fn env_for(&self, env: &Env, credentials: &[&str], wanted: impl Fn(&str) -> bool) -> Env {
        let mut env = env.clone();
        for (k, v) in self.routes_for(credentials, wanted) {
            env.set(&k, &v);
        }
        env
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_decides_a_route() {
        for k in ["SLACK_API_BASE", "SLACK_RELAY_URL", "https_proxy", "HTTPS_PROXY", "No_Proxy", "NODE_EXTRA_CA_CERTS", "NODE_TLS_REJECT_UNAUTHORIZED"] {
            assert!(routes(k), "{k}");
        }
        for k in ["SLACK_TOKEN", "SLACK_COOKIE", "SLACK_RELAY_TOKEN", "SLACK_RELAY_TRANSPORT", "TZ", "PATH"] {
            assert!(!routes(k), "{k}");
        }
    }

    #[test]
    fn a_file_holds_what_is_written_in_it() {
        assert!(holds("SLACK_TOKEN=xoxp-1\nB=2", "xoxp-1"));
        assert!(holds("export T = 'xoxp-1' # mine", "xoxp-1"));
        assert!(holds("T=xoxp-1", "xoxp-1"));
        assert!(!holds("T=xoxp-12", "xoxp-1"));
        assert!(!holds("T=axoxp-1", "xoxp-1"));
        assert!(!holds("T=$SLACK_TOKEN", "xoxp-1"));
        assert!(!holds("T=", ""));
    }

    #[test]
    fn routes_go_with_the_credentials_of_their_file() {
        let dir = std::env::temp_dir().join(format!("slack-project-env-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join(".env");
        std::fs::write(&file, "SLACK_TOKEN=xoxc-1\nSLACK_COOKIE=xoxd-1\nSLACK_API_BASE=http://a.test\nHTTP_PROXY=http://p.test\n").unwrap();
        let mut p = ProjectEnv::default();
        p.add(&file, "SLACK_API_BASE", "http://a.test");
        p.add(&file, "HTTP_PROXY", "http://p.test");
        let got = |c: &[&str]| p.routes_for(c, |_| true).len();
        assert_eq!(got(&["xoxc-1", "xoxd-1"]), 2);
        assert_eq!(got(&["xoxc-1", ""]), 2);
        assert_eq!(got(&["xoxc-1", "xoxd-saved"]), 0, "the cookie is another's");
        assert_eq!(got(&["xoxc-saved"]), 0);
        assert_eq!(got(&[]), 0, "nothing says whose it is");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
