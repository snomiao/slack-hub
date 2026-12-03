//! Where the Slack desktop app and the browsers keep a Slack session, read as
//! ts/slack-app.ts, ts/leveldb.ts and ts/chromeCookieWin.ts read them: the
//! desktop app's local storage (LevelDB), Chrome's local storage and its
//! cookie database (decrypted with the "peanuts" key, the GNOME keyring's
//! through `secret-tool`, or the macOS Keychain's through `security`), and
//! Firefox's cookies.sqlite.
//!
//! Paths are those the TypeScript computes from the environment it sees
//! (`process.env` after the dotenv files), platform by platform. Databases
//! are read from a copy in the temporary folder, as the TypeScript reads
//! them, so a browser that holds them open does not get in the way.

pub mod chrome;
pub mod desktop;
pub mod firefox;
pub mod leveldb;
pub mod scan;
#[allow(dead_code)] // Windows' app-bound cookies: proven by unit tests only.
pub mod win;

use crate::config::{Config, HandBack};
use std::path::{Path, PathBuf};

/// Why a reader stopped: the JavaScript has to answer, or the TypeScript
/// throws an Error with this message (which the command reports).
#[derive(Debug, PartialEq)]
pub enum Fault {
    HandBack,
    Throw(String),
}

impl From<HandBack> for Fault {
    fn from(_: HandBack) -> Fault {
        Fault::HandBack
    }
}

/// `process.platform` as the TypeScript branches on it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Platform {
    Linux,
    Mac,
    Windows,
    Other,
}

pub const PLATFORM: Platform = if cfg!(target_os = "linux") {
    Platform::Linux
} else if cfg!(target_os = "macos") {
    Platform::Mac
} else if cfg!(windows) {
    Platform::Windows
} else {
    Platform::Other
};

/// `existsSync`.
pub fn exists(p: &Path) -> bool {
    p.exists()
}

/// `path.join(...parts)` on Linux and macOS: the non-empty parts joined with
/// `/`, then normalised (`.` and `..` resolved, slashes collapsed; `.` for
/// nothing; a trailing slash kept).
pub fn join(parts: &[&str]) -> String {
    let joined = parts.iter().filter(|p| !p.is_empty()).copied().collect::<Vec<_>>().join("/");
    if joined.is_empty() {
        return ".".into();
    }
    let absolute = joined.starts_with('/');
    let trailing = joined.ends_with('/');
    let mut out: Vec<&str> = Vec::new();
    for seg in joined.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                if out.last().is_some_and(|l| *l != "..") {
                    out.pop();
                } else if !absolute {
                    out.push("..");
                }
            }
            s => out.push(s),
        }
    }
    let mut s = out.join("/");
    if absolute {
        s.insert(0, '/');
    }
    if s.is_empty() {
        s = if absolute { "/".into() } else { ".".into() };
    }
    if trailing && !s.ends_with('/') {
        s.push('/');
    }
    s
}

/// `path.dirname(p)` on Linux and macOS.
pub fn dirname(p: &str) -> String {
    let b = p.as_bytes();
    if b.is_empty() {
        return ".".into();
    }
    let root = b[0] == b'/';
    let mut end = None;
    let mut matched_slash = true;
    for i in (1..b.len()).rev() {
        if b[i] == b'/' {
            if !matched_slash {
                end = Some(i);
                break;
            }
        } else {
            matched_slash = false;
        }
    }
    match end {
        None if root => "/".into(),
        None => ".".into(),
        Some(1) if root => "//".into(),
        Some(e) => p[..e].to_string(),
    }
}

/// `process.env.HOME ?? homedir()`: ts/slack-app.ts's home.
pub fn home(cfg: &Config) -> String {
    cfg.env.get("HOME").map(str::to_string).unwrap_or_else(|| cfg.homedir().to_string_lossy().into_owned())
}

/// `readdirSync(dir)`: the names in the order the system lists them (as bun
/// does), or the error it throws.
pub fn read_dir(dir: &Path) -> Result<Vec<String>, Fault> {
    let entries = std::fs::read_dir(dir).map_err(|e| fs_error(&e, "scandir", dir))?;
    let mut names = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|_| Fault::HandBack)?;
        // A name that is not UTF-8 is one bun spells its own way.
        names.push(entry.file_name().into_string().map_err(|_| Fault::HandBack)?);
    }
    Ok(names)
}

/// The Error bun's fs functions throw, for the errors whose words are known
/// here; any other is the JavaScript's to report.
fn fs_error(e: &std::io::Error, syscall: &str, path: &Path) -> Fault {
    let text: (&str, &str) = match e.raw_os_error() {
        #[cfg(unix)]
        Some(libc::ENOENT) => ("ENOENT", "no such file or directory"),
        #[cfg(unix)]
        Some(libc::ENOTDIR) => ("ENOTDIR", "not a directory"),
        #[cfg(unix)]
        Some(libc::EACCES) => ("EACCES", "permission denied"),
        _ => return Fault::HandBack,
    };
    Fault::Throw(format!("{}: {}, {syscall} '{}'", text.0, text.1, path.display()))
}

/// `os.tmpdir()`.
fn tmpdir() -> PathBuf {
    let var = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    let mut p = var("TMPDIR").or_else(|| var("TMP")).or_else(|| var("TEMP")).unwrap_or_else(|| "/tmp".into());
    if p.len() > 1 && p.ends_with('/') {
        p.pop();
    }
    PathBuf::from(p)
}

/// `mkdtempSync(join(tmpdir(), prefix))`, removed again when dropped
/// (`rmSync(dir, { recursive: true, force: true })`).
pub struct TempDir(PathBuf);

impl TempDir {
    pub fn new(prefix: &str) -> Result<TempDir, Fault> {
        const CHARS: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
        let base = tmpdir();
        let mut seed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos()) ^ u128::from(std::process::id());
        for _ in 0..100 {
            let suffix: String = (0..6)
                .map(|_| {
                    seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                    char::from(CHARS[((seed >> 64) % CHARS.len() as u128) as usize])
                })
                .collect();
            let dir = base.join(format!("{prefix}{suffix}"));
            match create_private_dir(&dir) {
                Ok(()) => return Ok(TempDir(dir)),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(_) => return Err(Fault::HandBack),
            }
        }
        Err(Fault::HandBack)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new().mode(0o700).create(dir)
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A column's value as bun:sqlite gives it to JavaScript.
#[derive(Clone, Debug, PartialEq)]
pub enum Cell {
    Null,
    Integer(i64),
    Real(f64),
    Text(String),
    Blob(Vec<u8>),
}

/// `new Database(path, { readonly: true }).prepare(sql).get()`: the first
/// row, or why it failed (the TypeScript only ever catches that).
pub fn first_row(path: &Path, sql: &str, columns: usize) -> Result<Option<Vec<Cell>>, ()> {
    use rusqlite::types::ValueRef;
    use rusqlite::{Connection, OpenFlags};
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX).map_err(|_| ())?;
    let mut stmt = db.prepare(sql).map_err(|_| ())?;
    let mut rows = stmt.query([]).map_err(|_| ())?;
    let Some(row) = rows.next().map_err(|_| ())? else { return Ok(None) };
    let mut cells = Vec::new();
    for i in 0..columns {
        cells.push(match row.get_ref(i).map_err(|_| ())? {
            ValueRef::Null => Cell::Null,
            ValueRef::Integer(n) => Cell::Integer(n),
            ValueRef::Real(x) => Cell::Real(x),
            ValueRef::Text(t) => Cell::Text(String::from_utf8_lossy(t).into_owned()),
            ValueRef::Blob(b) => Cell::Blob(b.to_vec()),
        });
    }
    Ok(Some(cells))
}

/// `copyFileSync(from, to)`.
pub fn copy_file(from: &Path, to: &Path) -> std::io::Result<()> {
    if std::fs::metadata(from)?.is_dir() {
        return Err(std::io::Error::other("a directory"));
    }
    std::fs::copy(from, to).map(|_| ())
}

/// `execFileSync(cmd, args, { encoding: "utf8", stdio: ["ignore", "pipe",
/// "ignore"] })` with `process.env`: its output, or `None` where it throws
/// (not found, a non-zero exit, a signal).
pub fn exec_file(cfg: &Config, cmd: &str, args: &[&str]) -> Option<String> {
    let mut c = std::process::Command::new(cmd);
    c.args(args);
    run(cfg, c)
}

/// `execSync(command, …)`: the same, through `/bin/sh -c`.
pub fn exec_sh(cfg: &Config, command: &str) -> Option<String> {
    let mut c = std::process::Command::new("/bin/sh");
    c.arg("-c").arg(command);
    run(cfg, c)
}

fn run(cfg: &Config, mut c: std::process::Command) -> Option<String> {
    use std::process::Stdio;
    c.env_clear().envs(cfg.env.vars()).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    let out = c.output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// `str.trimEnd()`.
pub fn trim_end(s: &str) -> &str {
    s.trim_end_matches(crate::js::is_space)
}

/// `pbkdf2Sync(password, "saltysalt", iterations, 16, "sha1")`: Chrome's
/// cookie key.
pub fn chrome_key(password: &str, iterations: u32) -> [u8; 16] {
    let mut key = [0u8; 16];
    let n = std::num::NonZeroU32::new(iterations).unwrap_or(std::num::NonZeroU32::MIN);
    ring::pbkdf2::derive(ring::pbkdf2::PBKDF2_HMAC_SHA1, n, b"saltysalt", password.as_bytes(), &mut key);
    key
}

/// `createDecipheriv("aes-128-cbc", key, iv)` with padding, `update` then
/// `final`: `None` where `final` throws (a partial or empty last block, bad
/// padding).
pub fn aes_128_cbc_decrypt(key: &[u8; 16], iv: &[u8], data: &[u8]) -> Option<Vec<u8>> {
    use aes::cipher::{block_padding::Pkcs7, BlockDecryptMut, KeyIvInit};
    let iv: [u8; 16] = iv.try_into().ok()?;
    if data.is_empty() || !data.len().is_multiple_of(16) {
        return None;
    }
    let mut buf = data.to_vec();
    let n = cbc::Decryptor::<aes::Aes128>::new(key.into(), &iv.into()).decrypt_padded_mut::<Pkcs7>(&mut buf).ok()?.len();
    buf.truncate(n);
    Some(buf)
}

/// `createHash("sha256").update(s).digest()`.
pub fn sha256(data: &[u8]) -> [u8; 32] {
    let d = ring::digest::digest(&ring::digest::SHA256, data);
    let mut out = [0u8; 32];
    out.copy_from_slice(d.as_ref());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn join_is_node_path_join() {
        assert_eq!(join(&["/home/u", ".config", "google-chrome"]), "/home/u/.config/google-chrome");
        assert_eq!(join(&["", ".config", "Slack"]), ".config/Slack");
        assert_eq!(join(&["/home/u/", "a/../b", "./c"]), "/home/u/b/c");
        assert_eq!(join(&["", ""]), ".");
        assert_eq!(join(&["/", ".."]), "/");
        assert_eq!(join(&["a", "../../b"]), "../b");
        assert_eq!(join(&["a/", ""]), "a/");
        assert_eq!(join(&["//x//", "y"]), "/x/y");
    }

    #[test]
    fn dirname_is_node_path_dirname() {
        assert_eq!(dirname("/home/u/.mozilla/firefox"), "/home/u/.mozilla");
        for (p, d) in [("/a//b", "/a/"), ("a/b//", "a"), ("/a", "/"), ("//a", "//"), ("a", "."), ("", "."), ("/", "/")] {
            assert_eq!(dirname(p), d, "{p}");
        }
    }

    #[test]
    fn chrome_crypto_matches_node() {
        // pbkdf2Sync("peanuts", "saltysalt", 1, 16, "sha1"), from node.
        assert_eq!(hex(&chrome_key("peanuts", 1)), "fd621fe5a2b402539dfa147ca9272778");
        assert_eq!(hex(&chrome_key("pw", 1003)), "9fe81a627e83dd33b73a9dc7d148aa54");
        let key = chrome_key("peanuts", 1);
        // createCipheriv("aes-128-cbc", key, " ".repeat(16)) of "xoxd-abc", from node.
        let ct = unhex("5b2096ce2c0a4770e8dede15db828ef3");
        assert_eq!(aes_128_cbc_decrypt(&key, &[b' '; 16], &ct).as_deref(), Some(&b"xoxd-abc"[..]));
        assert_eq!(aes_128_cbc_decrypt(&key, &[b' '; 16], &ct[..15]), None);
        assert_eq!(aes_128_cbc_decrypt(&key, &[b' '; 16], &[]), None);
    }

    pub fn hex(b: &[u8]) -> String {
        b.iter().map(|x| format!("{x:02x}")).collect()
    }

    pub fn unhex(s: &str) -> Vec<u8> {
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
    }
}
