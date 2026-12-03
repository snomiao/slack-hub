//! The dotenv files, both kinds.
//!
//! bun loads `.env` files from the working directory before any script runs,
//! with its own parser: by NODE_ENV, highest precedence first,
//!
//!   production: .env.production.local, .env.local, .env.production, .env
//!   test:       .env.test.local, .env.test, .env
//!   otherwise:  .env.development.local, .env.local, .env.development, .env
//!
//! A key the environment (or a file before it) already has keeps its value.
//! `bun_env` reads the forms shown to read the same way (KEY=value, `export`,
//! quotes, comments, `$VAR` from the environment); anything else hands back.
//!
//! Then ts/cli.ts loadDotenvFiles reads its own list with a simpler parser
//! (`cli_line`), and ts/profiles.ts readEnvFile reads env files with the same
//! one.

use crate::config::HandBack;
use crate::js;
use std::path::Path;

/// The files bun loads from the working directory, highest precedence first.
pub fn bun_files(node_env: Option<&str>) -> &'static [&'static str] {
    match node_env {
        Some("production") => &[".env.production.local", ".env.local", ".env.production", ".env"],
        Some("test") => &[".env.test.local", ".env.test", ".env"],
        _ => &[".env.development.local", ".env.local", ".env.development", ".env"],
    }
}

/// Variables a bun .env file may not set here: the runtime reads them itself
/// (time zone, colour, options, locale), so they would act on bun and not on
/// this binary.
fn runtime_var(key: &str) -> bool {
    matches!(key, "TZ" | "TZDIR" | "NO_COLOR" | "FORCE_COLOR" | "PATH" | "HOME" | "USERPROFILE" | "LANG" | "LANGUAGE")
        || key.starts_with("LC_")
        || key.starts_with("BUN_")
        || (key.starts_with("NODE_") && key != "NODE_ENV")
}

/// One value as written: its pieces, literal text or `$NAME`.
enum Piece {
    Text(String),
    Var(String),
}

fn is_key_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_'
}

fn is_key_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// `$NAME` and `${NAME}` in `s`; any other `$` is not proven.
fn pieces(s: &str) -> Result<Vec<Piece>, HandBack> {
    let mut out = Vec::new();
    let mut text = String::new();
    let mut it = s.char_indices().peekable();
    while let Some((i, c)) = it.next() {
        if c != '$' {
            text.push(c);
            continue;
        }
        let rest = &s[i + 1..];
        let (name, used) = if let Some(inner) = rest.strip_prefix('{') {
            let end = inner.find('}').ok_or(HandBack)?;
            (&inner[..end], end + 2)
        } else {
            let end = rest.find(|c: char| !is_key_char(c)).unwrap_or(rest.len());
            (&rest[..end], end)
        };
        if name.is_empty() || !name.chars().all(is_key_char) {
            return Err(HandBack);
        }
        if !text.is_empty() {
            out.push(Piece::Text(std::mem::take(&mut text)));
        }
        out.push(Piece::Var(name.to_string()));
        for _ in 0..used {
            it.next();
        }
    }
    if !text.is_empty() {
        out.push(Piece::Text(text));
    }
    Ok(out)
}

/// After a closing quote: blanks, then nothing or a comment.
fn tail_ok(rest: &str) -> bool {
    let t = rest.trim_start_matches([' ', '\t']);
    t.is_empty() || t.starts_with('#')
}

/// One line of a bun .env file: `None` for a blank line or a comment.
fn bun_line(line: &str) -> Result<Option<(String, Vec<Piece>)>, HandBack> {
    let t = line.trim_start_matches([' ', '\t']);
    if t.is_empty() || t.starts_with('#') {
        return Ok(None);
    }
    let t = match t.strip_prefix("export") {
        Some(rest) if rest.starts_with([' ', '\t']) => rest.trim_start_matches([' ', '\t']),
        _ => t,
    };
    let key_len = t.find(|c: char| !is_key_char(c)).unwrap_or(t.len());
    let key = &t[..key_len];
    if !key.starts_with(is_key_start) {
        return Err(HandBack);
    }
    let rest = t[key_len..].trim_start_matches([' ', '\t']);
    let value = rest.strip_prefix('=').ok_or(HandBack)?.trim_start_matches([' ', '\t']);
    let pieces = match value.chars().next() {
        Some('"') => {
            let end = value[1..].find('"').ok_or(HandBack)? + 1;
            let inner = &value[1..end];
            if !tail_ok(&value[end + 1..]) {
                return Err(HandBack);
            }
            // `\n` is a newline; every other backslash is not proven.
            let mut s = String::new();
            let mut chars = inner.chars();
            while let Some(c) = chars.next() {
                match c {
                    '\\' if chars.next() == Some('n') => s.push('\n'),
                    '\\' => return Err(HandBack),
                    c => s.push(c),
                }
            }
            pieces(&s)?
        }
        Some('\'') => {
            let end = value[1..].find('\'').ok_or(HandBack)? + 1;
            let inner = &value[1..end];
            if !tail_ok(&value[end + 1..]) || inner.contains(['$', '\\']) {
                return Err(HandBack);
            }
            vec![Piece::Text(inner.to_string())]
        }
        _ => {
            // Unquoted: a `#` starts a comment, even with no space before it.
            let v = value.split('#').next().unwrap_or("").trim_end_matches([' ', '\t']);
            if v.contains(['"', '\'', '`', '\\']) {
                return Err(HandBack);
            }
            pieces(v)?
        }
    };
    Ok(Some((key.to_string(), pieces)))
}

/// A bun .env file's KEY/value pieces, the last of a repeated key winning.
fn bun_file(path: &Path) -> Result<Vec<(String, Vec<Piece>)>, HandBack> {
    let bytes = std::fs::read(path).map_err(|_| HandBack)?;
    let text = String::from_utf8(bytes).map_err(|_| HandBack)?;
    let text = text.strip_prefix('\u{FEFF}').unwrap_or(&text);
    let mut out: Vec<(String, Vec<Piece>)> = Vec::new();
    for raw in text.split('\n') {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        if line.contains('\r') || line.chars().any(|c| c.is_control() && c != '\t') {
            return Err(HandBack);
        }
        if let Some((k, v)) = bun_line(line)? {
            match out.iter_mut().find(|(ok, _)| *ok == k) {
                Some(slot) => slot.1 = v,
                None => out.push((k, v)),
            }
        }
    }
    Ok(out)
}

/// What bun adds to the environment from the working directory's .env files.
/// `lookup` is the environment bun started with.
pub fn bun_env(cwd: &Path, lookup: &dyn Fn(&str) -> Option<String>) -> Result<Vec<(String, String)>, HandBack> {
    let node_env = lookup("NODE_ENV");
    let mut files = Vec::new();
    for name in bun_files(node_env.as_deref()) {
        let path = cwd.join(name);
        match std::fs::metadata(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Ok(m) if m.is_file() => files.push(bun_file(&path)?),
            _ => return Err(HandBack),
        }
    }
    let defined = |name: &str| files.iter().any(|f| f.iter().any(|(k, _)| k == name));
    let mut out: Vec<(String, String)> = Vec::new();
    for file in &files {
        for (key, pieces) in file {
            let mut value = String::new();
            for p in pieces {
                match p {
                    Piece::Text(t) => value.push_str(t),
                    // Only the environment's own variables: how bun expands one
                    // its files define depends on the order it reads them.
                    Piece::Var(name) if defined(name) => return Err(HandBack),
                    Piece::Var(name) => value.push_str(&lookup(name).unwrap_or_default()),
                }
            }
            if lookup(key).is_some() || out.iter().any(|(k, _)| k == key) {
                continue;
            }
            if runtime_var(key) {
                return Err(HandBack);
            }
            out.push((key.clone(), value));
        }
    }
    Ok(out)
}

/// KEY=value lines as ts/cli.ts loadDotenv and ts/profiles.ts parseEnvVars
/// split them; `None` for a line they skip.
pub fn cli_line(raw: &str) -> Option<(&str, &str)> {
    let line = js::trim(raw);
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    let eq = line.find('=')?;
    let key = js::trim(&line[..eq]);
    let mut val = js::trim(&line[eq + 1..]);
    if (val.starts_with('"') && val.ends_with('"')) || (val.starts_with('\'') && val.ends_with('\'')) {
        val = if val.len() >= 2 { &val[1..val.len() - 1] } else { "" };
    }
    Some((key, val))
}

/// ts/identity.ts readEnvFile's line: `/^\s*(?:export\s+)?([A-Za-z_][A-Za-z0-9_]*)\s*=\s*(.*?)\s*$/`,
/// then one pair of matching quotes off the value.
pub fn identity_line(line: &str) -> Option<(String, String)> {
    fn key_value(s: &str) -> Option<(String, String)> {
        let key_len = s.find(|c: char| !is_key_char(c)).unwrap_or(s.len());
        let key = &s[..key_len];
        if !key.starts_with(is_key_start) {
            return None;
        }
        let rest = s[key_len..].trim_start_matches(js::is_space).strip_prefix('=')?;
        let v = js::trim(rest);
        // `.` matches no line terminator.
        if v.contains(['\r', '\u{2028}', '\u{2029}']) {
            return None;
        }
        let mut cs = v.chars();
        let (first, last) = (cs.next(), cs.next_back());
        let v = match (first, last) {
            (Some(q @ ('"' | '\'')), Some(l)) if l == q => &v[1..v.len() - 1],
            _ => v,
        };
        Some((key.to_string(), v.to_string()))
    }
    let s = line.trim_start_matches(js::is_space);
    if let Some(rest) = s.strip_prefix("export") {
        let after = rest.trim_start_matches(js::is_space);
        if after.len() < rest.len() {
            if let Some(kv) = key_value(after) {
                return Some(kv);
            }
        }
    }
    key_value(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bun(text: &str, env: &[(&str, &str)]) -> Result<Vec<(String, String)>, HandBack> {
        let dir = std::env::temp_dir().join(format!("slack-dotenv-test-{}-{}", std::process::id(), text.len()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(".env"), text).unwrap();
        let env: Vec<(String, String)> = env.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        let r = bun_env(&dir, &|k| env.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone()));
        std::fs::remove_dir_all(&dir).unwrap();
        r
    }

    fn pairs(p: &[(&str, &str)]) -> Vec<(String, String)> {
        p.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    /// Each as bun read it (`bun -e` over the same file).
    #[test]
    fn bun_forms() {
        assert_eq!(bun("X1=plain\nX2 = spaced \nexport X3=exp\n", &[]), Ok(pairs(&[("X1", "plain"), ("X2", "spaced"), ("X3", "exp")])));
        assert_eq!(bun("X4=\"dq\"\nX5='sq'\nX7=a#b\nX8=a #b\nX9=\"a\" # c\nX10='a'#c\n", &[]), Ok(pairs(&[("X4", "dq"), ("X5", "sq"), ("X7", "a"), ("X8", "a"), ("X9", "a"), ("X10", "a")])));
        assert_eq!(bun("X11=$X1\nX12=${X1}x\nX13=\"pre $X1 post\"\nX16=$UNDEF\nX17=$1abc\n", &[("X1", "one")]), Ok(pairs(&[("X11", "one"), ("X12", "onex"), ("X13", "pre one post"), ("X16", ""), ("X17", "")])));
        assert_eq!(bun("X1=\"a\\nb\"\nX2=\nX3=\"\"\nX4=''\nX5=#c\n", &[]), Ok(pairs(&[("X1", "a\nb"), ("X2", ""), ("X3", ""), ("X4", ""), ("X5", "")])));
        assert_eq!(bun("\u{feff}X1=a\r\nX1=b\r\n  # c\n\tX2=\"q\"\t# c", &[]), Ok(pairs(&[("X1", "b"), ("X2", "q")])));
        assert_eq!(bun("X1=file\nX2=$X1\n", &[("X1", "shell")]), Err(HandBack));
        assert_eq!(bun("X1=shadowed\n", &[("X1", "shell")]), Ok(vec![]));
        for bad in ["X1='$X0'\n", "X1=\"a\\tb\"\n", "X1=a\\b\n", "X1=`bt`\n", "X1=\"multi\nline\"\n", "X1: v\n", "X.1=v\n", "X1\n", "X1=\"a\" b\n", "X1=$\n", "X1=${A:-b}\n", "X1=a\rb\n", "TZ=UTC\n", "NO_COLOR=1\n", "BUN_X=1\n"] {
            assert_eq!(bun(bad, &[]), Err(HandBack), "{bad:?}");
        }
        assert_eq!(bun("NODE_ENV=test\n", &[]), Ok(pairs(&[("NODE_ENV", "test")])));
    }

    #[test]
    fn identity_lines() {
        assert_eq!(identity_line("  export  SLACK_BOT_TOKEN = 'xoxb-1'  "), Some(("SLACK_BOT_TOKEN".into(), "xoxb-1".into())));
        assert_eq!(identity_line("export=1"), Some(("export".into(), "1".into())));
        assert_eq!(identity_line("export =1"), Some(("export".into(), "1".into())));
        assert_eq!(identity_line("A=\"x\"\r"), Some(("A".into(), "x".into())));
        assert_eq!(identity_line("A=x\ry"), None);
        assert_eq!(identity_line("A='x\""), Some(("A".into(), "'x\"".into())));
        assert_eq!(identity_line("A='"), Some(("A".into(), "'".into())));
        assert_eq!(identity_line("1A=x"), None);
        assert_eq!(identity_line("# A=x"), None);
    }
}
