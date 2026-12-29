//! `node:path` as the JavaScript sees it on Windows, `path.win32`, and
//! `realpathSync`'s answer there: what the path helpers of settings.rs,
//! scope.rs, profiles_write.rs and files.rs compute when the binary runs on
//! Windows, so that the paths it prints, writes and compares are the
//! JavaScript's (`\` between the parts, drive letters and UNC roots kept).
//! On Linux and macOS those helpers keep their POSIX code; `WIN` decides,
//! and each helper takes `win` so that `cargo test` runs both anywhere.
//!
//! The functions follow Node's lib/path.js as bun 1.4 has it (bun's own
//! port, which lacks Node 20's later rule that a relative path with a colon
//! in it is written `.\`-first). tests/parity/win-path.json records what
//! bun gives for each case of tests/parity/win-path.ts; the tests here
//! compare against it, and tests/parity/win-path.test.ts checks that bun
//! still gives it.

/// Whether the JavaScript's `node:path` is `path.win32`.
pub const WIN: bool = cfg!(windows);

fn is_sep(c: u8) -> bool {
    c == b'/' || c == b'\\'
}

/// `A-Z` or `a-z`, the letters a drive is named by.
fn is_drive_letter(c: u8) -> bool {
    c.is_ascii_alphabetic()
}

/// `X:` at the start.
fn has_drive(b: &[u8]) -> bool {
    b.len() >= 2 && is_drive_letter(b[0]) && b[1] == b':'
}

/// lib/path.js normalizeString with `\` as the separator: `.` and empty
/// segments dropped, `..` taking the segment before it (kept, at the start,
/// when `allow_above_root`).
fn normalize_string(path: &str, allow_above_root: bool) -> String {
    let b = path.as_bytes();
    let mut res = String::new();
    let mut last_segment_length = 0usize;
    let mut last_slash: isize = -1;
    let mut dots: i32 = 0;
    let mut code = 0u8;
    for i in 0..=b.len() {
        if i < b.len() {
            code = b[i];
        } else if is_sep(code) {
            break;
        } else {
            code = b'/';
        }
        if is_sep(code) {
            let i = i as isize;
            if last_slash == i - 1 || dots == 1 {
                // A separator after a separator, or after `.`: nothing.
            } else if dots == 2 {
                let rb = res.as_bytes();
                let ends_in_dotdot = rb.len() >= 2 && last_segment_length == 2 && rb[rb.len() - 1] == b'.' && rb[rb.len() - 2] == b'.';
                if !ends_in_dotdot {
                    if res.len() > 2 {
                        match res.rfind('\\') {
                            None => {
                                res.clear();
                                last_segment_length = 0;
                            }
                            Some(at) => {
                                res.truncate(at);
                                last_segment_length = res.rfind('\\').map_or(res.len(), |k| res.len() - 1 - k);
                            }
                        }
                        last_slash = i;
                        dots = 0;
                        continue;
                    } else if !res.is_empty() {
                        res.clear();
                        last_segment_length = 0;
                        last_slash = i;
                        dots = 0;
                        continue;
                    }
                }
                if allow_above_root {
                    res.push_str(if res.is_empty() { ".." } else { "\\.." });
                    last_segment_length = 2;
                }
            } else {
                let segment = &path[(last_slash + 1) as usize..i as usize];
                if !res.is_empty() {
                    res.push('\\');
                }
                res.push_str(segment);
                last_segment_length = (i - last_slash - 1) as usize;
            }
            last_slash = i;
            dots = 0;
        } else if code == b'.' && dots != -1 {
            dots += 1;
        } else {
            dots = -1;
        }
    }
    res
}

/// A UNC root at the start of `b` (`\\server\share`, either separator):
/// the end of the server's name, where the share's starts, and where it
/// ends. `None` when the separators and names are not all there.
fn unc_root(b: &[u8]) -> Option<(usize, usize, usize)> {
    if b.len() < 2 || !is_sep(b[0]) || !is_sep(b[1]) {
        return None;
    }
    let mut j = 2;
    while j < b.len() && !is_sep(b[j]) {
        j += 1;
    }
    if j >= b.len() || j == 2 {
        return None;
    }
    let server_end = j;
    while j < b.len() && is_sep(b[j]) {
        j += 1;
    }
    if j >= b.len() || j == server_end {
        return None;
    }
    let share_start = j;
    while j < b.len() && !is_sep(b[j]) {
        j += 1;
    }
    Some((server_end, share_start, j))
}

/// `path.win32.normalize(p)`.
pub fn normalize(p: &str) -> String {
    let b = p.as_bytes();
    if b.is_empty() {
        return ".".into();
    }
    if b.len() == 1 {
        return if b[0] == b'/' { "\\".into() } else { p.into() };
    }
    let mut root_end = 0;
    let mut device: Option<String> = None;
    let mut absolute = false;
    if is_sep(b[0]) {
        absolute = true;
        if is_sep(b[1]) {
            if let Some((server_end, share_start, j)) = unc_root(b) {
                if j == b.len() {
                    // A UNC root and nothing else.
                    return format!("\\\\{}\\{}\\", &p[2..server_end], &p[share_start..]);
                }
                if j != share_start {
                    device = Some(format!("\\\\{}\\{}", &p[2..server_end], &p[share_start..j]));
                    root_end = j;
                }
            }
        } else {
            root_end = 1;
        }
    } else if has_drive(b) {
        device = Some(p[..2].to_string());
        root_end = 2;
        if b.len() > 2 && is_sep(b[2]) {
            absolute = true;
            root_end = 3;
        }
    }
    let mut tail = if root_end < b.len() { normalize_string(&p[root_end..], !absolute) } else { String::new() };
    if tail.is_empty() && !absolute {
        tail.push('.');
    }
    if !tail.is_empty() && is_sep(b[b.len() - 1]) {
        tail.push('\\');
    }
    match (device, absolute) {
        (None, true) => format!("\\{tail}"),
        (None, false) => tail,
        (Some(d), true) => format!("{d}\\{tail}"),
        (Some(d), false) => format!("{d}{tail}"),
    }
}

/// `path.win32.join(...parts)`.
pub fn join(parts: &[&str]) -> String {
    let given: Vec<&str> = parts.iter().copied().filter(|p| !p.is_empty()).collect();
    let Some(first) = given.first() else { return ".".into() };
    let mut joined = given.join("\\");
    // Two separators at the start would read as a UNC root; unless the
    // first part plainly is one (two separators and a name), they become one.
    let f = first.as_bytes();
    let mut needs_replace = true;
    let mut slashes = 0;
    if is_sep(f[0]) {
        slashes += 1;
        if f.len() > 1 && is_sep(f[1]) {
            slashes += 1;
            if f.len() > 2 {
                if is_sep(f[2]) {
                    slashes += 1;
                } else {
                    needs_replace = false;
                }
            }
        }
    }
    if needs_replace {
        let j = joined.as_bytes();
        while slashes < j.len() && is_sep(j[slashes]) {
            slashes += 1;
        }
        if slashes >= 2 {
            joined = format!("\\{}", &joined[slashes..]);
        }
    }
    normalize(&joined)
}

/// `path.win32.dirname(p)`.
pub fn dirname(p: &str) -> String {
    let b = p.as_bytes();
    if b.is_empty() {
        return ".".into();
    }
    if b.len() == 1 {
        return if is_sep(b[0]) { p.into() } else { ".".into() };
    }
    let mut root_end: Option<usize> = None;
    let mut offset = 0;
    if is_sep(b[0]) {
        root_end = Some(1);
        offset = 1;
        if is_sep(b[1]) {
            if let Some((_, share_start, j)) = unc_root(b) {
                if j == b.len() {
                    return p.into();
                }
                if j != share_start {
                    // The separator after the root is part of it.
                    root_end = Some(j + 1);
                    offset = j + 1;
                }
            }
        }
    } else if has_drive(b) {
        let end = if b.len() > 2 && is_sep(b[2]) { 3 } else { 2 };
        root_end = Some(end);
        offset = end;
    }
    let mut end = None;
    let mut matched_sep = true;
    for i in (offset..b.len()).rev() {
        if is_sep(b[i]) {
            if !matched_sep {
                end = Some(i);
                break;
            }
        } else {
            matched_sep = false;
        }
    }
    match end.or(root_end) {
        None => ".".into(),
        Some(e) => p[..e].to_string(),
    }
}

/// `path.win32.basename(p)`: the last part, separators at the end dropped,
/// and never a drive's `X:`.
pub fn basename(p: &str) -> String {
    let b = p.as_bytes();
    let mut start = if has_drive(b) { 2 } else { 0 };
    let mut end = None;
    let mut matched_sep = true;
    for i in (start..b.len()).rev() {
        if is_sep(b[i]) {
            if !matched_sep {
                start = i + 1;
                break;
            }
        } else if end.is_none() {
            matched_sep = false;
            end = Some(i + 1);
        }
    }
    end.map_or_else(String::new, |e| p[start..e].to_string())
}

/// `\\?\…` or `\\.\…` (either separator): a path in Windows' device
/// namespace, which bun and Node have resolved in different ways.
fn device_namespace(b: &[u8]) -> bool {
    b.len() >= 4 && is_sep(b[0]) && is_sep(b[1]) && matches!(b[2], b'?' | b'.') && is_sep(b[3])
}

/// `X:` not followed by a separator: relative to that drive's own working
/// directory, which only `process.env["=X:"]` knows.
fn drive_relative(b: &[u8]) -> bool {
    has_drive(b) && !(b.len() > 2 && is_sep(b[2]))
}

/// `path.win32.resolve(p)` where `process.cwd()` is `cwd`. `None` (not
/// answered here: see profiles_write::resolve_path) when that needs more than the working
/// directory, or when bun's answer is not shown to be this one: a
/// drive-relative `p` (`D:x`, `D:`), a path in the device namespace
/// (`\\?\`, `\\.\`), a working directory that is not absolute with a drive
/// or UNC root, or (`p` empty or `.`) one that Node would give back as it
/// is and that is not already normalized.
pub fn resolve(cwd: &str, p: &str) -> Option<String> {
    let (c, pb) = (cwd.as_bytes(), p.as_bytes());
    if drive_relative(pb) || device_namespace(pb) || device_namespace(c) {
        return None;
    }
    let mut device = String::new();
    let mut tail = String::new();
    let mut absolute = false;
    let mut done = false;
    for path in [p, cwd] {
        if path.is_empty() {
            continue;
        }
        let b = path.as_bytes();
        let mut root_end = 0;
        let mut here = String::new();
        let mut is_absolute = false;
        if b.len() == 1 {
            if is_sep(b[0]) {
                root_end = 1;
                is_absolute = true;
            }
        } else if is_sep(b[0]) {
            is_absolute = true;
            if is_sep(b[1]) {
                if let Some((server_end, share_start, j)) = unc_root(b) {
                    if j == b.len() || j != share_start {
                        here = format!("\\\\{}\\{}", &path[2..server_end], &path[share_start..j]);
                        root_end = j;
                    }
                }
            } else {
                root_end = 1;
            }
        } else if has_drive(b) {
            here = path[..2].to_string();
            root_end = 2;
            if b.len() > 2 && is_sep(b[2]) {
                is_absolute = true;
                root_end = 3;
            }
        }
        if !here.is_empty() {
            if device.is_empty() {
                device = here;
            } else if !here.eq_ignore_ascii_case(&device) {
                // Another device's path: not this one's.
                continue;
            }
        }
        if absolute {
            if !device.is_empty() {
                done = true;
                break;
            }
        } else {
            tail = format!("{}\\{tail}", &path[root_end..]);
            absolute = is_absolute;
            if absolute && !device.is_empty() {
                done = true;
                break;
            }
        }
    }
    if !done {
        // The drive's own working directory, or the process's, would be next.
        return None;
    }
    let resolved = format!("{device}\\{}", normalize_string(&tail, false));
    if matches!(p, "" | ".") && is_sep(c[0]) && resolved != cwd {
        // Node gives a working directory under a UNC root back as it is.
        return None;
    }
    Some(resolved)
}

/// What `realpathSync` gives for a path that `std::fs::canonicalize` made
/// `canonical` of. On Linux and macOS, that path. On Windows bun asks libuv
/// (uv_fs_realpath), which takes the same final path of the file's handle
/// and drops its `\\?\` (`\\?\UNC\server\…` becoming `\\server\…`); any
/// other form is an error there, `None`, which the TypeScript catches.
pub fn realpath_text(canonical: &str) -> Option<String> {
    realpath_text_as(canonical, WIN)
}

/// `realpathSync(raw)`, else `raw` where it throws (as the TypeScript's
/// callers catch it); `None` where the binary cannot say which. On Linux and
/// macOS the path `canonicalize` gives. On Windows bun 1.4's realpathSync
/// keeps a path as it is written (an 8.3 short name like `RUNNER~1` stays,
/// so does each name's case) where the final path of the file's handle
/// spells it as the disk does: the answer is certain only where the two are
/// the same, the path as written; a link or a different spelling is `None`.
pub fn realpath_sync(raw: &str) -> Option<String> {
    match std::fs::canonicalize(raw) {
        Err(_) => Some(raw.to_string()),
        Ok(p) => {
            let real = realpath_text(p.to_str()?)?;
            (!WIN || real == raw).then_some(real)
        }
    }
}

fn realpath_text_as(canonical: &str, win: bool) -> Option<String> {
    if !win {
        return Some(canonical.to_string());
    }
    if let Some(rest) = canonical.strip_prefix("\\\\?\\UNC\\") {
        return Some(format!("\\\\{rest}"));
    }
    canonical.strip_prefix("\\\\?\\").map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn corpus() -> Value {
        serde_json::from_str(include_str!("../../tests/parity/win-path.json")).expect("the corpus is JSON")
    }

    fn strs(v: &Value) -> Vec<&str> {
        v.as_array().expect("an array").iter().map(|s| s.as_str().expect("a string")).collect()
    }

    /// Each function over every case of tests/parity/win-path.json, against
    /// what bun's `path.win32` gave.
    #[test]
    fn agrees_with_bun() {
        let corpus = corpus();
        let mut failures = Vec::new();
        let mut check = |what: String, ours: String, bun: &Value| {
            if bun.as_str() != Some(ours.as_str()) {
                failures.push(format!("{what}: {ours:?}, bun: {bun}"));
            }
        };
        let paths = corpus["paths"].as_array().unwrap();
        assert!(paths.len() > 500, "the corpus has its cases");
        for c in paths {
            let p = c["p"].as_str().unwrap();
            check(format!("normalize({p:?})"), normalize(p), &c["normalize"]);
            check(format!("dirname({p:?})"), dirname(p), &c["dirname"]);
            check(format!("basename({p:?})"), basename(p), &c["basename"]);
        }
        for c in corpus["joins"].as_array().unwrap() {
            let parts = strs(&c["parts"]);
            check(format!("join({parts:?})"), join(&parts), &c["join"]);
        }
        let mut resolved = 0;
        for c in corpus["resolves"].as_array().unwrap() {
            let (cwd, p) = (c["cwd"].as_str().unwrap(), c["p"].as_str().unwrap());
            // bun's answer with `cwd` as the first argument, which stands for
            // process.cwd() in every case that `resolve` answers.
            if let Some(ours) = resolve(cwd, p) {
                resolved += 1;
                check(format!("resolve({cwd:?}, {p:?})"), ours, &c["resolve"]);
            }
        }
        assert!(resolved > 300, "only {resolved} resolved");
        assert!(failures.is_empty(), "{} disagreements:\n{}", failures.len(), failures.join("\n"));
    }

    /// The paths the ported commands build, as the JavaScript builds them.
    #[test]
    fn the_commands_paths() {
        assert_eq!(join(&["C:\\Users\\alice\\proj\\.slack-hub", "outbox"]), "C:\\Users\\alice\\proj\\.slack-hub\\outbox");
        assert_eq!(join(&["C:\\Users\\alice", ".config/slack-cli/sent.sqlite"]), "C:\\Users\\alice\\.config\\slack-cli\\sent.sqlite");
        assert_eq!(join(&["\\\\srv\\shr\\proj", ".slack-hub"]), "\\\\srv\\shr\\proj\\.slack-hub");
        assert_eq!(join(&["out", "a.png"]), "out\\a.png");
        assert_eq!(join(&["//srv/shr", "x"]), "\\\\srv\\shr\\x");
        assert_eq!(dirname("C:\\Users\\alice\\proj"), "C:\\Users\\alice");
        assert_eq!(dirname("C:\\Users"), "C:\\");
        assert_eq!(dirname("C:\\"), "C:\\");
        assert_eq!(dirname("\\\\srv\\shr\\proj"), "\\\\srv\\shr\\");
        assert_eq!(dirname("\\\\srv\\shr\\"), "\\\\srv\\shr\\");
        assert_eq!(basename("C:\\s\\outbox\\2026-01-01T00-00-00-000Z-1.yml"), "2026-01-01T00-00-00-000Z-1.yml");
        assert_eq!(basename("C:/s/inbox/C00000001-1.yml"), "C00000001-1.yml");
        assert_eq!(basename("C:"), "");
        assert_eq!(resolve("C:\\Users\\alice\\proj", "."), Some("C:\\Users\\alice\\proj".into()));
        assert_eq!(resolve("C:\\Users\\alice\\proj", "..\\other/x"), Some("C:\\Users\\alice\\other\\x".into()));
        assert_eq!(resolve("C:\\Users\\alice\\proj", "\\tmp"), Some("C:\\tmp".into()));
        assert_eq!(resolve("C:\\Users\\alice\\proj", "d:/w/"), Some("d:\\w".into()));
        assert_eq!(resolve("\\\\srv\\shr\\proj", "/x"), Some("\\\\srv\\shr\\x".into()));
        assert_eq!(resolve("\\\\srv\\shr\\proj", ""), Some("\\\\srv\\shr\\proj".into()));
    }

    /// What needs more than the working directory.
    #[test]
    fn resolve_declines_what_needs_more_than_the_working_directory() {
        for p in ["D:x", "D:", "c:..\\x", "\\\\?\\C:\\x", "//./pipe/x"] {
            assert_eq!(resolve("C:\\w", p), None, "{p}");
        }
        assert_eq!(resolve("\\\\?\\C:\\w", "x"), None);
        // Not absolute: process.cwd() would be next.
        assert_eq!(resolve("w", "x"), None);
        assert_eq!(resolve("\\w", "x"), None);
        // A UNC working directory Node would give back as it is.
        assert_eq!(resolve("\\\\srv\\shr\\a\\", "."), None);
        assert_eq!(resolve("\\\\srv\\shr\\a\\", "b"), Some("\\\\srv\\shr\\a\\b".into()));
    }

    #[test]
    fn realpath_drops_the_verbatim_prefix_as_libuv_does() {
        assert_eq!(realpath_text_as("\\\\?\\C:\\Users\\alice", true).as_deref(), Some("C:\\Users\\alice"));
        assert_eq!(realpath_text_as("\\\\?\\UNC\\srv\\shr\\a", true).as_deref(), Some("\\\\srv\\shr\\a"));
        assert_eq!(realpath_text_as("C:\\Users\\alice", true), None);
        assert_eq!(realpath_text_as("/private/var/x", false).as_deref(), Some("/private/var/x"));
    }
}
