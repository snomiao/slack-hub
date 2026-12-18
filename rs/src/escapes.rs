//! ts/escapes.ts (`\n`, `\t`, `\\` and their `¥` spellings in a message
//! argument), the shell quoting of the retry commands ts/cli.ts prints
//! (shQuote), and a message read from stdin (isStdinArg, stdinText).
//!
//! stdin can be read once. A command that read it and then hands the
//! invocation to the JavaScript first puts what it read back where the
//! JavaScript will read it (`give_back_stdin`), so it reads the same text:
//! on Linux and macOS at fd 0, which the JavaScript inherits as it replaces
//! this process; on Windows, where it is a child process, through a pipe
//! (`js_fallback::feed_stdin`).

use crate::js;
use std::cell::RefCell;

const LEADS: [char; 2] = ['\\', '\u{A5}'];

/// unescapeArg: a lead (`\` or `¥`) is consumed with the character after
/// it; `n` and `t` make a newline and a tab, a lead makes itself; anything
/// else is left as it was, lead included.
pub fn unescape_arg(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if !LEADS.contains(&c) {
            out.push(c);
            continue;
        }
        match chars.next() {
            None => out.push(c),
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('\\') => out.push('\\'),
            Some('\u{A5}') => out.push('\u{A5}'),
            Some(next) => {
                out.push(c);
                out.push(next);
            }
        }
    }
    out
}

/// hasEscapes.
#[allow(dead_code)]
pub fn has_escapes(s: &str) -> bool {
    unescape_arg(s) != s
}

/// escapeArg, the inverse of `unescape_arg`: each lead doubled (as `\` and
/// the lead), then real newlines and tabs written as `\n` and `\t`.
#[allow(dead_code)]
pub fn escape_arg(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            c if LEADS.contains(&c) => {
                out.push('\\');
                out.push(c);
            }
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out
}

/// ts/cli.ts shQuote: single-quoted for a POSIX shell.
#[allow(dead_code)]
pub fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// ts/cli.ts isStdinArg: the message is `-`, or `""` (what yargs makes of a
/// lone `-` positional) while the raw arguments hold a `-`. `raw` is
/// `process.argv.slice(2)`: every argument, `@who` included.
pub fn is_stdin_arg(v: Option<&str>, raw: &[String]) -> bool {
    v == Some("-") || (v == Some("") && raw.iter().any(|a| a == "-"))
}

thread_local! {
    /// What `stdin_text` read, for `give_back_stdin`.
    static READ: RefCell<Option<Vec<u8>>> = const { RefCell::new(None) };
}

/// ts/cli.ts stdinText: `Bun.stdin.text()` (UTF-8, a BOM dropped, bad bytes
/// as U+FFFD) without its trailing whitespace (`/\s+$/`).
///
/// On Windows too, where bun 1.4's `await Bun.stdin.text()` ends the
/// command instead (exit 0, nothing said, before a byte is read): the binary
/// reads stdin there as everywhere else.
pub fn stdin_text() -> String {
    let bytes = stdin_bytes();
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let text = text.strip_prefix('\u{FEFF}').unwrap_or(&text);
    text.trim_end_matches(js::is_space).to_string()
}

/// All of stdin as bytes (`readFileSync(0)`), kept for `give_back_stdin`.
pub fn stdin_bytes() -> Vec<u8> {
    use std::io::Read;
    let mut bytes = Vec::new();
    // An unreadable stdin reads as empty, as bun's does.
    let _ = std::io::stdin().lock().read_to_end(&mut bytes);
    // Read twice (`reply` with `-` as its text from stdin), the JavaScript
    // would read all of it the first time too.
    READ.with(|r| r.borrow_mut().get_or_insert_with(Vec::new).extend_from_slice(&bytes));
    bytes
}

/// Before a hand-back: stdin as it was, if `stdin_text` (or `stdin_bytes`) read it. `false` when
/// it cannot be put back (then the invocation must not be handed back).
/// Nothing read, nothing changes: the JavaScript reads this process's stdin.
pub fn give_back_stdin() -> bool {
    let Some(bytes) = READ.with(|r| r.borrow_mut().take()) else { return true };
    put_back(bytes)
}

#[cfg(unix)]
fn put_back(bytes: Vec<u8>) -> bool {
    use std::io::{Seek, Write};
    use std::os::fd::AsRawFd;
    // An unnamed file holding the bytes, at its start, as fd 0.
    let dir = std::env::temp_dir();
    let path = dir.join(format!("slack-stdin-{}-{}", std::process::id(), crate::quiet::now_ms()));
    let Ok(mut f) = std::fs::OpenOptions::new().read(true).write(true).create_new(true).open(&path) else { return false };
    let _ = std::fs::remove_file(&path);
    if f.write_all(&bytes).is_err() || f.rewind().is_err() {
        return false;
    }
    // SAFETY: dup2 onto stdin; both descriptors are valid here.
    unsafe { libc::dup2(f.as_raw_fd(), 0) == 0 }
}

/// The JavaScript is a child process here: `js_fallback::run` writes the
/// bytes to its stdin.
#[cfg(not(unix))]
fn put_back(bytes: Vec<u8>) -> bool {
    crate::js_fallback::feed_stdin(bytes);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes() {
        assert_eq!(unescape_arg("a\\nb\\tc\\\\n ¥n ¥¥ ¥1000 C:\\path \\"), "a\nb\tc\\n \n ¥ ¥1000 C:\\path \\");
        assert_eq!(unescape_arg("\\😀\\n"), "\\😀\n");
        assert_eq!(unescape_arg("￥n"), "￥n");
        for s in ["a\nb", "\\n", "¥n\t\\", "x\\\\y", ""] {
            assert_eq!(unescape_arg(&escape_arg(s)), s, "{s:?}");
        }
        assert_eq!(escape_arg("a\\b¥\n\t"), "a\\\\b\\¥\\n\\t");
        assert!(has_escapes("a\\n") && !has_escapes("a\\x"));
        assert_eq!(sh_quote("it's"), "'it'\\''s'");
    }

    #[test]
    fn stdin_arg() {
        let raw = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(is_stdin_arg(Some("-"), &raw(&[])));
        assert!(is_stdin_arg(Some(""), &raw(&["send", "#x", "-"])));
        assert!(!is_stdin_arg(Some(""), &raw(&["send", "#x", ""])));
        assert!(!is_stdin_arg(None, &raw(&["-"])));
    }
}
