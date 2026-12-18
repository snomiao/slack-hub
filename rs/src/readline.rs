//! `readline/promises`' `createInterface({ input: process.stdin, output:
//! process.stdout })` and `rl.question(…)`, as bun 1.4's node:readline does
//! them, for ts/auth.ts's prompts.
//!
//! Two modes, as in Node: when stdout is a terminal the interface is a
//! "terminal" one, which puts a terminal stdin in raw mode and edits the line
//! itself (echo, cursor keys, history, undo, the kill ring), writing what
//! Node's readline writes (`ESC[1G ESC[0J` + prompt + `ESC[nG` on each
//! refresh); otherwise it reads lines, the prompt written as it is.
//!
//! What JavaScript's event loop decides is kept: input that arrives while no
//! question waits is a line nobody listens to; the end of stdin closes the
//! interface, so a question then waits forever and the process ends with 0,
//! and a question after it throws "readline was closed"; Ctrl+C, or Ctrl+D on
//! an empty line, rejects the question ("Aborted with Ctrl+C"). Input is read
//! when bun would read it: while a question waits, and (`pump`) where the
//! TypeScript awaits something else, such as a request.

use crate::out;
use std::time::{Duration, Instant};

/// How a question ended other than with an answer: the Error it rejects with.
pub type Rejected = String;

/// `crlfDelay`: a `\n` this soon after a `\r` is the same line end.
const CRLF_DELAY: Duration = Duration::from_millis(100);
/// `escapeCodeTimeout`: a lone ESC is the escape key after this long.
const ESCAPE_TIMEOUT: Duration = Duration::from_millis(500);
const HISTORY_SIZE: usize = 30;
const KILL_RING_MAX: usize = 32;
const UNDO_MAX: usize = 2048;
const TAB_SIZE: usize = 8;

// ─────────────────────────────── stdin ───────────────────────────────

/// What reading fd 0 gave.
enum Input {
    Data(Vec<u8>),
    End,
    /// Nothing yet (a poll that timed out).
    None,
}

/// One read of stdin, waiting at most `wait` (forever when `None`).
fn read_stdin(wait: Option<Duration>) -> Input {
    #[cfg(unix)]
    {
        let timeout = wait.map_or(-1, |d| d.as_millis().min(i32::MAX as u128) as i32);
        let mut pfd = libc::pollfd { fd: 0, events: libc::POLLIN, revents: 0 };
        loop {
            // SAFETY: one pollfd, for fd 0.
            let r = unsafe { libc::poll(&mut pfd, 1, timeout) };
            if r == 0 {
                return Input::None;
            }
            if r < 0 {
                if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                return Input::End;
            }
            break;
        }
        let mut buf = vec![0u8; 65536];
        loop {
            // SAFETY: reads into a buffer of its length.
            let n = unsafe { libc::read(0, buf.as_mut_ptr().cast(), buf.len()) };
            if n > 0 {
                buf.truncate(n as usize);
                return Input::Data(buf);
            }
            if n < 0 && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return Input::End;
        }
    }
    #[cfg(windows)]
    {
        win::read_stdin(wait)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = wait;
        Input::End
    }
}

/// stdin and stdout on Windows: what libuv does for bun there.
#[cfg(windows)]
mod win {
    use super::Input;
    use std::io::Read;
    use std::os::windows::io::AsRawHandle;
    use std::time::{Duration, Instant};

    pub type Handle = *mut core::ffi::c_void;
    const FILE_TYPE_CHAR: u32 = 2;
    const FILE_TYPE_PIPE: u32 = 3;
    const WAIT_OBJECT_0: u32 = 0;
    const INFINITE: u32 = u32::MAX;
    pub const ENABLE_PROCESSED_INPUT: u32 = 0x1;
    pub const ENABLE_LINE_INPUT: u32 = 0x2;
    pub const ENABLE_ECHO_INPUT: u32 = 0x4;
    pub const ENABLE_WINDOW_INPUT: u32 = 0x8;
    pub const ENABLE_VIRTUAL_TERMINAL_INPUT: u32 = 0x200;
    pub const ENABLE_VIRTUAL_TERMINAL_PROCESSING: u32 = 0x4;

    #[repr(C)]
    #[derive(Default)]
    pub struct Coord {
        pub x: i16,
        pub y: i16,
    }
    #[repr(C)]
    #[derive(Default)]
    pub struct SmallRect {
        pub left: i16,
        pub top: i16,
        pub right: i16,
        pub bottom: i16,
    }
    #[repr(C)]
    #[derive(Default)]
    pub struct ScreenBufferInfo {
        pub size: Coord,
        pub cursor: Coord,
        pub attributes: u16,
        pub window: SmallRect,
        pub max_size: Coord,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetFileType(h: Handle) -> u32;
        fn PeekNamedPipe(h: Handle, buf: *mut u8, size: u32, read: *mut u32, avail: *mut u32, left: *mut u32) -> i32;
        fn WaitForSingleObject(h: Handle, ms: u32) -> u32;
        pub fn GetConsoleMode(h: Handle, mode: *mut u32) -> i32;
        pub fn SetConsoleMode(h: Handle, mode: u32) -> i32;
        pub fn GetConsoleScreenBufferInfo(h: Handle, info: *mut ScreenBufferInfo) -> i32;
    }

    pub fn stdin() -> Handle {
        std::io::stdin().as_raw_handle().cast()
    }

    pub fn stdout() -> Handle {
        std::io::stdout().as_raw_handle().cast()
    }

    /// Whether stdin has something to read within `wait` (`None`: it does
    /// not, in time). A pipe is asked how much it holds (a closed one has
    /// its end to read); a console is waited on; anything else (a file, NUL)
    /// can always be read.
    fn ready(wait: Duration) -> bool {
        let h = stdin();
        // SAFETY: the process's stdin handle, which stays open.
        let kind = unsafe { GetFileType(h) };
        let deadline = Instant::now() + wait;
        match kind {
            FILE_TYPE_PIPE => loop {
                let mut avail = 0u32;
                // SAFETY: only the count is asked for.
                let ok = unsafe { PeekNamedPipe(h, std::ptr::null_mut(), 0, std::ptr::null_mut(), &mut avail, std::ptr::null_mut()) };
                if ok == 0 || avail > 0 {
                    return true;
                }
                let now = Instant::now();
                if now >= deadline {
                    return false;
                }
                std::thread::sleep((deadline - now).min(Duration::from_millis(2)));
            },
            FILE_TYPE_CHAR => {
                let ms = wait.as_millis().min(u128::from(INFINITE - 1)) as u32;
                // SAFETY: waiting on the console input handle.
                unsafe { WaitForSingleObject(h, ms) == WAIT_OBJECT_0 }
            }
            _ => true,
        }
    }

    pub fn read_stdin(wait: Option<Duration>) -> Input {
        if let Some(w) = wait {
            if !ready(w) {
                return Input::None;
            }
        }
        let mut buf = vec![0u8; 65536];
        loop {
            match std::io::stdin().lock().read(&mut buf) {
                Ok(0) => return Input::End,
                Ok(n) => {
                    buf.truncate(n);
                    return Input::Data(buf);
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => return Input::End,
            }
        }
    }
}

// ─────────────────────────────── the terminal ───────────────────────────────

#[cfg(unix)]
static SAVED: std::sync::Mutex<Option<libc::termios>> = std::sync::Mutex::new(None);
/// The console's input and output modes before raw mode, on Windows.
#[cfg(windows)]
static SAVED: std::sync::Mutex<Option<(u32, Option<u32>)>> = std::sync::Mutex::new(None);

/// `process.stdin.setRawMode(on)`, as libuv's (and bun's) raw mode: no echo,
/// no line editing, no signals; output keeps turning `\n` into `\r\n`.
fn set_raw_mode(on: bool) {
    #[cfg(unix)]
    {
        let mut saved = SAVED.lock().unwrap_or_else(|p| p.into_inner());
        // SAFETY: tcgetattr/tcsetattr on fd 0 with a termios of our own.
        unsafe {
            if on {
                let mut orig: libc::termios = std::mem::zeroed();
                if libc::tcgetattr(0, &mut orig) != 0 {
                    return;
                }
                if saved.is_none() {
                    *saved = Some(orig);
                }
                let mut t = orig;
                t.c_iflag &= !(libc::BRKINT | libc::ICRNL | libc::INPCK | libc::ISTRIP | libc::IXON);
                t.c_oflag |= libc::ONLCR;
                t.c_cflag |= libc::CS8;
                t.c_lflag &= !(libc::ECHO | libc::ICANON | libc::IEXTEN | libc::ISIG);
                t.c_cc[libc::VMIN] = 1;
                t.c_cc[libc::VTIME] = 0;
                libc::tcsetattr(0, libc::TCSADRAIN, &t);
            } else if let Some(orig) = saved.as_ref() {
                libc::tcsetattr(0, libc::TCSADRAIN, orig);
            }
        }
    }
    #[cfg(windows)]
    {
        use win::*;
        let mut saved = SAVED.lock().unwrap_or_else(|p| p.into_inner());
        // SAFETY: console modes of the process's own stdin and stdout.
        unsafe {
            if on {
                let mut input = 0u32;
                if GetConsoleMode(stdin(), &mut input) == 0 {
                    return;
                }
                let mut output = 0u32;
                let output = (GetConsoleMode(stdout(), &mut output) != 0).then_some(output);
                if saved.is_none() {
                    *saved = Some((input, output));
                }
                // libuv's raw mode (UV_TTY_MODE_RAW), the keys as VT
                // sequences, which it makes of them itself; and the escape
                // sequences readline writes understood by the console.
                let raw = (input & !(ENABLE_ECHO_INPUT | ENABLE_LINE_INPUT | ENABLE_PROCESSED_INPUT)) | ENABLE_WINDOW_INPUT | ENABLE_VIRTUAL_TERMINAL_INPUT;
                SetConsoleMode(stdin(), raw);
                if let Some(o) = output {
                    SetConsoleMode(stdout(), o | ENABLE_VIRTUAL_TERMINAL_PROCESSING);
                }
            } else if let Some((input, output)) = *saved {
                SetConsoleMode(stdin(), input);
                if let Some(o) = output {
                    SetConsoleMode(stdout(), o);
                }
            }
        }
    }
    #[cfg(not(any(unix, windows)))]
    let _ = on;
}

/// The terminal as it was before raw mode, as bun leaves it when it exits.
pub fn restore_terminal() {
    #[cfg(windows)]
    {
        use win::*;
        let saved = SAVED.lock().unwrap_or_else(|p| p.into_inner());
        if let Some((input, output)) = *saved {
            // SAFETY: as in set_raw_mode.
            unsafe {
                SetConsoleMode(stdin(), input);
                if let Some(o) = output {
                    SetConsoleMode(stdout(), o);
                }
            }
        }
    }
    #[cfg(unix)]
    {
        let saved = SAVED.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(orig) = saved.as_ref() {
            // SAFETY: as in set_raw_mode.
            unsafe {
                libc::tcsetattr(0, libc::TCSADRAIN, orig);
            }
        }
    }
}

fn is_tty(fd: i32) -> bool {
    #[cfg(unix)]
    {
        // SAFETY: isatty takes any descriptor.
        unsafe { libc::isatty(fd) == 1 }
    }
    #[cfg(not(unix))]
    {
        use std::io::IsTerminal;
        match fd {
            0 => std::io::stdin().is_terminal(),
            1 => std::io::stdout().is_terminal(),
            _ => std::io::stderr().is_terminal(),
        }
    }
}

/// `output.columns`, or Infinity (`None`) when the terminal says 0.
fn columns() -> Option<usize> {
    #[cfg(unix)]
    {
        let mut ws: libc::winsize = unsafe { std::mem::zeroed() };
        // SAFETY: TIOCGWINSZ fills a winsize.
        let r = unsafe { libc::ioctl(1, libc::TIOCGWINSZ, &mut ws) };
        if r == 0 && ws.ws_col > 0 {
            return Some(usize::from(ws.ws_col));
        }
    }
    #[cfg(windows)]
    {
        // libuv: the window's width.
        let mut info = win::ScreenBufferInfo::default();
        // SAFETY: fills a CONSOLE_SCREEN_BUFFER_INFO.
        if unsafe { win::GetConsoleScreenBufferInfo(win::stdout(), &mut info) } != 0 {
            let cols = i32::from(info.window.right) - i32::from(info.window.left) + 1;
            if cols > 0 {
                return Some(cols as usize);
            }
        }
    }
    None
}

// ─────────────────────────────── strings ───────────────────────────────

type U16s = Vec<u16>;

fn u16s(s: &str) -> U16s {
    s.encode_utf16().collect()
}

fn text(u: &[u16]) -> String {
    String::from_utf16_lossy(u)
}

/// `str.codePointAt(i)`.
fn code_point_at(s: &[u16], i: usize) -> Option<u32> {
    let a = u32::from(*s.get(i)?);
    if (0xD800..0xDC00).contains(&a) {
        if let Some(&b) = s.get(i + 1) {
            let b = u32::from(b);
            if (0xDC00..0xE000).contains(&b) {
                return Some(0x10000 + ((a - 0xD800) << 10) + (b - 0xDC00));
            }
        }
    }
    Some(a)
}

/// charLengthLeft.
fn char_length_left(s: &[u16], i: usize) -> usize {
    if i == 0 {
        return 0;
    }
    if (i > 1 && code_point_at(s, i - 2).is_some_and(|c| c >= 0x10000)) || code_point_at(s, i - 1).is_some_and(|c| c >= 0x10000) {
        2
    } else {
        1
    }
}

/// charLengthAt.
fn char_length_at(s: &[u16], i: usize) -> usize {
    if s.len() <= i {
        return 1;
    }
    if code_point_at(s, i).is_some_and(|c| c >= 0x10000) { 2 } else { 1 }
}

/// The code points of a string, each as its UTF-16 units (`for (const c of s)`).
fn code_points(s: &[u16]) -> Vec<U16s> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < s.len() {
        let n = char_length_at(s, i).min(s.len() - i);
        out.push(s[i..i + n].to_vec());
        i += n;
    }
    out
}

/// `getStringWidth(char, false)`: Bun.stringWidth of one code point.
fn char_width(c: &[u16]) -> usize {
    let Some(cp) = code_point_at(c, 0) else { return 0 };
    let Some(ch) = char::from_u32(cp) else { return 1 };
    if ch.is_control() {
        return 0;
    }
    unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0)
}

/// JavaScript's `\s`.
fn is_js_space(u: u16) -> bool {
    char::from_u32(u32::from(u)).is_some_and(crate::js::is_space)
}

/// JavaScript's `\w`.
fn is_word(u: u16) -> bool {
    u < 0x80 && (u8::try_from(u).is_ok_and(|b| b.is_ascii_alphanumeric() || b == b'_'))
}

/// The length of `/^\s*(?:[^\w\s]+|\w+)?/` at the start of `s`.
fn word_left_len(s: &[u16]) -> usize {
    let mut i = s.iter().take_while(|u| is_js_space(**u)).count();
    let rest = &s[i..];
    let other = rest.iter().take_while(|u| !is_word(**u) && !is_js_space(**u)).count();
    i += if other > 0 { other } else { rest.iter().take_while(|u| is_word(**u)).count() };
    i
}

/// The length of `/^(?:\s+|[^\w\s]+|\w+)\s*/` (`spaces_in_other`: `\W+`
/// in place of `[^\w\s]+`, as kDeleteWordRight has it) at the start of `s`.
fn word_right_len(s: &[u16], spaces_in_other: bool) -> usize {
    let spaces = s.iter().take_while(|u| is_js_space(**u)).count();
    let mut i = if spaces > 0 {
        spaces
    } else {
        let other = s.iter().take_while(|u| !is_word(**u) && (spaces_in_other || !is_js_space(**u))).count();
        if other > 0 { other } else { s.iter().take_while(|u| is_word(**u)).count() }
    };
    i += s[i..].iter().take_while(|u| is_js_space(**u)).count();
    i
}

/// `ArrayFrom(s).reverse().join("")`: by code points.
fn reversed(s: &[u16]) -> U16s {
    code_points(s).into_iter().rev().flatten().collect()
}

// ─────────────────────────────── keys ───────────────────────────────

/// A keypress as emitKeys makes it.
#[derive(Clone, Debug, Default)]
struct Key {
    sequence: U16s,
    name: Option<String>,
    ctrl: bool,
    meta: bool,
    shift: bool,
}

/// emitKeys: the key a run of characters (code points) makes, once it is
/// complete. `Some((consumed, Some((s, key))))` emits the key with `s` (none
/// for an escape sequence); `Some((consumed, None))` consumes without a
/// key; `None` waits for more. An empty character is the escape timeout.
#[allow(clippy::type_complexity)]
fn emit_keys(chars: &[U16s]) -> Option<(usize, Option<(Option<U16s>, Key)>)> {
    let mut i = 0;
    let mut next = || -> Option<U16s> {
        let c = chars.get(i)?.clone();
        i += 1;
        Some(c)
    };
    let is = |c: &U16s, s: &str| *c == u16s(s);
    let digit = |c: &U16s| c.len() == 1 && (0x30..=0x39).contains(&c[0]);
    let mut ch = next()?;
    let mut s = ch.clone();
    let mut escaped = false;
    let mut key = Key::default();
    if is(&ch, "\x1b") {
        escaped = true;
        ch = next()?;
        s.extend(&ch);
        if is(&ch, "\x1b") {
            ch = next()?;
            s.extend(&ch);
        }
    }
    if escaped && (is(&ch, "O") || is(&ch, "[")) {
        let mut code = text(&ch);
        let mut modifier: i64 = 0;
        if is(&ch, "O") {
            ch = next()?;
            s.extend(&ch);
            if digit(&ch) {
                modifier = i64::from(ch[0] - 0x30) - 1;
                ch = next()?;
                s.extend(&ch);
            }
            code += &text(&ch);
        } else {
            ch = next()?;
            s.extend(&ch);
            if is(&ch, "[") {
                code += "[";
                ch = next()?;
                s.extend(&ch);
            }
            let cmd_start = s.len() - 1;
            if digit(&ch) {
                ch = next()?;
                s.extend(&ch);
                if digit(&ch) {
                    ch = next()?;
                    s.extend(&ch);
                    if digit(&ch) {
                        ch = next()?;
                        s.extend(&ch);
                    }
                }
            }
            if is(&ch, ";") {
                ch = next()?;
                s.extend(&ch);
                if digit(&ch) {
                    let extra = next()?;
                    s.extend(&extra);
                }
            }
            let cmd = text(&s[cmd_start..]);
            if let Some((a, b, c, d)) = sequence_tilde(&cmd) {
                match d {
                    Some(d) => code += &d,
                    None => {
                        code += &(a + &c);
                        modifier = b.map_or(1, i64::from) - 1;
                    }
                }
            } else if let Some((m3, m4)) = sequence_letter(&cmd) {
                code.push(m4);
                modifier = m3.map_or(1, i64::from) - 1;
            } else {
                code += &cmd;
            }
        }
        key.ctrl = modifier & 4 != 0;
        key.meta = modifier & 10 != 0;
        key.shift = modifier & 1 != 0;
        let (name, shift, ctrl) = key_name(&code);
        key.name = Some(name.to_string());
        key.shift |= shift;
        key.ctrl |= ctrl;
    } else if is(&ch, "\r") {
        key.name = Some("return".into());
        key.meta = escaped;
    } else if is(&ch, "\n") {
        key.name = Some("enter".into());
        key.meta = escaped;
    } else if is(&ch, "\t") {
        key.name = Some("tab".into());
        key.meta = escaped;
    } else if is(&ch, "\x08") || is(&ch, "\x7f") {
        key.name = Some("backspace".into());
        key.meta = escaped;
    } else if is(&ch, "\x1b") {
        key.name = Some("escape".into());
        key.meta = escaped;
    } else if is(&ch, " ") {
        key.name = Some("space".into());
        key.meta = escaped;
    } else if !escaped && (ch.is_empty() || ch[0] <= 0x1a) {
        // `ch <= "\x1a"` (the empty string included).
        let c = ch.first().copied().unwrap_or(0);
        key.name = char::from_u32(u32::from(c) + u32::from(b'a') - 1).map(|c| c.to_string());
        key.ctrl = true;
    } else if ch.len() == 1 && (ch[0] as u8 as u16 == ch[0]) && (ch[0] as u8).is_ascii_alphanumeric() {
        let c = ch[0] as u8 as char;
        key.name = Some(c.to_ascii_lowercase().to_string());
        key.shift = c.is_ascii_uppercase();
        key.meta = escaped;
    } else if escaped {
        key.name = if ch.is_empty() { Some("escape".into()) } else { None };
        key.meta = true;
    }
    key.sequence = s.clone();
    let consumed = i;
    if !s.is_empty() && (key.name.is_some() || escaped) {
        return Some((consumed, Some((if escaped { None } else { Some(s) }, key))));
    }
    if char_length_at(&s, 0) == s.len() {
        return Some((consumed, Some((Some(s), key))));
    }
    Some((consumed, None))
}

/// `/^(?:(\d\d?)(?:;(\d))?([~^$])|(\d{3}~))$/`.
fn sequence_tilde(cmd: &str) -> Option<(String, Option<u8>, String, Option<String>)> {
    let b = cmd.as_bytes();
    if b.len() == 4 && b[..3].iter().all(u8::is_ascii_digit) && b[3] == b'~' {
        return Some((String::new(), None, String::new(), Some(cmd.to_string())));
    }
    let d = b.iter().take_while(|c| c.is_ascii_digit()).count();
    if !(1..=2).contains(&d) {
        return None;
    }
    let mut i = d;
    let mut m2 = None;
    if b.get(i) == Some(&b';') && b.get(i + 1).is_some_and(u8::is_ascii_digit) {
        m2 = Some(b[i + 1] - b'0');
        i += 2;
    }
    if i + 1 == b.len() && matches!(b[i], b'~' | b'^' | b'$') {
        return Some((cmd[..d].to_string(), m2, (b[i] as char).to_string(), None));
    }
    None
}

/// `/^((\d;)?(\d))?([A-Za-z])$/`: the modifier digit and the letter.
fn sequence_letter(cmd: &str) -> Option<(Option<u8>, char)> {
    let b = cmd.as_bytes();
    let letter = |c: u8| c.is_ascii_alphabetic().then_some(c as char);
    match b {
        [l] => Some((None, letter(*l)?)),
        [d, l] if d.is_ascii_digit() => Some((Some(d - b'0'), letter(*l)?)),
        [x, b';', d, l] if x.is_ascii_digit() && d.is_ascii_digit() => Some((Some(d - b'0'), letter(*l)?)),
        _ => None,
    }
}

/// emitKeys' table of escape codes: (name, shift, ctrl).
fn key_name(code: &str) -> (&'static str, bool, bool) {
    match code {
        "[P" | "OP" | "[11~" | "[[A" => ("f1", false, false),
        "[Q" | "OQ" | "[12~" | "[[B" => ("f2", false, false),
        "[R" | "OR" | "[13~" | "[[C" => ("f3", false, false),
        "[S" | "OS" | "[14~" | "[[D" => ("f4", false, false),
        "[200~" => ("paste-start", false, false),
        "[201~" => ("paste-end", false, false),
        "[[E" | "[15~" => ("f5", false, false),
        "[17~" => ("f6", false, false),
        "[18~" => ("f7", false, false),
        "[19~" => ("f8", false, false),
        "[20~" => ("f9", false, false),
        "[21~" => ("f10", false, false),
        "[23~" => ("f11", false, false),
        "[24~" => ("f12", false, false),
        "[A" | "OA" => ("up", false, false),
        "[B" | "OB" => ("down", false, false),
        "[C" | "OC" => ("right", false, false),
        "[D" | "OD" => ("left", false, false),
        "[E" | "OE" => ("clear", false, false),
        "[F" | "OF" | "[4~" | "[8~" => ("end", false, false),
        "[H" | "OH" | "[1~" | "[7~" => ("home", false, false),
        "[2~" => ("insert", false, false),
        "[3~" => ("delete", false, false),
        "[5~" | "[[5~" => ("pageup", false, false),
        "[6~" | "[[6~" => ("pagedown", false, false),
        "[a" => ("up", true, false),
        "[b" => ("down", true, false),
        "[c" => ("right", true, false),
        "[d" => ("left", true, false),
        "[e" => ("clear", true, false),
        "[2$" => ("insert", true, false),
        "[3$" => ("delete", true, false),
        "[5$" => ("pageup", true, false),
        "[6$" => ("pagedown", true, false),
        "[7$" => ("home", true, false),
        "[8$" => ("end", true, false),
        "Oa" => ("up", false, true),
        "Ob" => ("down", false, true),
        "Oc" => ("right", false, true),
        "Od" => ("left", false, true),
        "Oe" => ("clear", false, true),
        "[2^" => ("insert", false, true),
        "[3^" => ("delete", false, true),
        "[5^" => ("pageup", false, true),
        "[6^" => ("pagedown", false, true),
        "[7^" => ("home", false, true),
        "[8^" => ("end", false, true),
        "[Z" => ("tab", true, false),
        _ => ("undefined", false, false),
    }
}

// ─────────────────────────────── UTF-8 ───────────────────────────────

/// `new StringDecoder("utf8")`: bytes to text, an unfinished character kept
/// for the next write.
#[derive(Default)]
struct Decoder {
    pending: Vec<u8>,
}

impl Decoder {
    fn write(&mut self, bytes: &[u8]) -> String {
        self.pending.extend_from_slice(bytes);
        let buf = std::mem::take(&mut self.pending);
        // An unfinished sequence at the end waits for the rest.
        let mut keep = 0;
        for back in 1..=3.min(buf.len()) {
            let b = buf[buf.len() - back];
            if b & 0xC0 == 0x80 {
                continue;
            }
            let need = match b {
                0xF0..=0xF4 => 4,
                0xE0..=0xEF => 3,
                0xC2..=0xDF => 2,
                _ => 1,
            };
            if need > back {
                keep = back;
            }
            break;
        }
        let (now, later) = buf.split_at(buf.len() - keep);
        self.pending = later.to_vec();
        String::from_utf8_lossy(now).into_owned()
    }
}

// ─────────────────────────────── the interface ───────────────────────────────

/// One `createInterface({ input: process.stdin, output: process.stdout })`.
pub struct Rl {
    terminal: bool,
    raw: bool,
    closed: bool,
    paused: bool,
    dumb: bool,
    // The question waiting, and its answer once given.
    waiting: bool,
    answer: Option<String>,
    rejected: Option<Rejected>,
    prompt: U16s,
    old_prompt: U16s,
    // Line editing (terminal).
    line: U16s,
    cursor: usize,
    prev_rows: usize,
    history: Vec<U16s>,
    history_index: isize,
    substring_search: Option<U16s>,
    undo: Vec<(U16s, usize)>,
    redo: Vec<(U16s, usize)>,
    kill_ring: Vec<U16s>,
    kill_ring_cursor: usize,
    yanking: bool,
    saw_return_at: Option<Instant>,
    completion_enabled: bool,
    keys_pending: Vec<U16s>,
    escape_at: Option<Instant>,
    keypress_decoder: Decoder,
    // Line reading (not a terminal).
    decoder: Decoder,
    line_buffer: Option<U16s>,
}

impl Rl {
    /// createInterface: a terminal interface when stdout is one; a terminal
    /// stdin goes into raw mode then.
    pub fn new(term: Option<&str>) -> Rl {
        let terminal = is_tty(1);
        let raw = terminal && is_tty(0);
        if raw {
            set_raw_mode(true);
        }
        Rl {
            terminal,
            raw,
            closed: false,
            paused: false,
            dumb: term == Some("dumb"),
            waiting: false,
            answer: None,
            rejected: None,
            prompt: u16s("> "),
            old_prompt: Vec::new(),
            line: Vec::new(),
            cursor: 0,
            prev_rows: 0,
            history: Vec::new(),
            history_index: -1,
            substring_search: None,
            undo: Vec::new(),
            redo: Vec::new(),
            kill_ring: Vec::new(),
            kill_ring_cursor: 0,
            yanking: false,
            saw_return_at: None,
            completion_enabled: true,
            keys_pending: Vec::new(),
            escape_at: None,
            keypress_decoder: Decoder::default(),
            decoder: Decoder::default(),
            line_buffer: None,
        }
    }

    /// `rl.close()`.
    pub fn close(&mut self) {
        if self.closed {
            return;
        }
        self.paused = true;
        if self.terminal && self.raw {
            set_raw_mode(false);
        }
        self.closed = true;
    }

    /// `(await rl.question(q))`: the answer; `Err` with the message the
    /// question rejects with. A question that can no longer be answered (stdin
    /// ended) leaves nothing for bun to do: the process ends, with 0.
    pub fn question(&mut self, query: &str) -> Result<String, Rejected> {
        if self.closed {
            return Err("readline was closed".into());
        }
        self.old_prompt = std::mem::replace(&mut self.prompt, u16s(query));
        self.waiting = true;
        self.answer = None;
        self.rejected = None;
        self.prompt_();
        loop {
            if let Some(a) = self.answer.take() {
                return Ok(a);
            }
            if let Some(r) = self.rejected.take() {
                return Err(r);
            }
            if self.closed || self.paused {
                restore_terminal();
                out::exit(0);
            }
            let wait = self.escape_at.map(|t| ESCAPE_TIMEOUT.saturating_sub(t.elapsed()));
            match read_stdin(wait) {
                Input::Data(b) => self.data(&b),
                Input::End => self.end(),
                Input::None => self.escape_timeout(),
            }
        }
    }

    /// Where the TypeScript awaits something else: what stdin has for bun's
    /// event loop by then, with no question waiting.
    pub fn pump(&mut self) {
        while !self.closed && !self.paused {
            match read_stdin(Some(Duration::ZERO)) {
                Input::Data(b) => self.data(&b),
                Input::End => self.end(),
                Input::None => break,
            }
        }
    }

    fn write(&self, s: &[u16]) {
        out::raw(&text(s));
    }

    fn write_str(&self, s: &str) {
        out::raw(s);
    }

    /// `prompt()`.
    fn prompt_(&mut self) {
        if self.paused {
            self.paused = false;
        }
        if self.terminal && !self.dumb {
            self.cursor = 0;
            self.refresh_line();
        } else {
            self.write(&self.prompt.clone());
        }
    }

    /// kOnLine: the waiting question's answer, else a line nobody hears.
    fn on_line(&mut self, line: U16s) {
        if self.waiting {
            self.waiting = false;
            self.prompt = std::mem::take(&mut self.old_prompt);
            self.answer = Some(text(&line));
        }
    }

    fn end(&mut self) {
        // onend/ontermend: the unfinished line goes to `line` listeners
        // (none), then the interface closes.
        self.close();
    }

    fn data(&mut self, bytes: &[u8]) {
        if self.paused {
            return;
        }
        if self.terminal { self.keypress_data(bytes) } else { self.normal_write(bytes) }
    }

    // ─────────────── lines (not a terminal) ───────────────

    /// kNormalWrite.
    fn normal_write(&mut self, bytes: &[u8]) {
        let mut s = u16s(&self.decoder.write(bytes));
        if let Some(t) = self.saw_return_at {
            if t.elapsed() <= CRLF_DELAY {
                if s.first() == Some(&10) {
                    s.remove(0);
                }
                self.saw_return_at = None;
            }
        }
        let endings = line_endings(&s);
        if endings.is_empty() {
            if !s.is_empty() {
                self.line_buffer.get_or_insert_with(Vec::new).extend(s);
            }
            return;
        }
        if let Some(buf) = self.line_buffer.take().filter(|b| !b.is_empty()) {
            s = [buf, s].concat();
        }
        let endings = line_endings(&s);
        self.saw_return_at = (s.last() == Some(&13)).then(Instant::now);
        let mut start = 0;
        let mut lines = Vec::new();
        for (a, b) in &endings {
            lines.push(s[start..*a].to_vec());
            start = *b;
        }
        self.line_buffer = Some(s[start..].to_vec());
        for l in lines {
            self.on_line(l);
        }
    }

    // ─────────────── keys (a terminal) ───────────────

    /// emitKeypressEvents' onData.
    fn keypress_data(&mut self, bytes: &[u8]) {
        let s = u16s(&self.keypress_decoder.write(bytes));
        if s.is_empty() {
            return;
        }
        self.escape_at = None;
        self.completion_enabled = false;
        let chars = code_points(&s);
        let n = chars.len();
        for (k, c) in chars.into_iter().enumerate() {
            if k + 1 == n {
                self.completion_enabled = true;
            }
            let last_is_escape = k + 1 == n && c == [0x1b];
            self.feed_key_char(c);
            if last_is_escape {
                self.escape_at = Some(Instant::now());
            }
        }
    }

    fn escape_timeout(&mut self) {
        self.escape_at = None;
        self.feed_key_char(Vec::new());
    }

    fn feed_key_char(&mut self, c: U16s) {
        self.keys_pending.push(c);
        while let Some((consumed, emitted)) = emit_keys(&self.keys_pending) {
            self.keys_pending.drain(..consumed);
            if let Some((s, key)) = emitted {
                self.tty_write(s, &key);
            }
            if self.keys_pending.is_empty() {
                break;
            }
        }
    }

    /// kTtyWrite.
    fn tty_write(&mut self, s: Option<U16s>, key: &Key) {
        let name = key.name.as_deref();
        if !key.meta || name != Some("y") {
            self.yanking = false;
        }
        if matches!(name, Some("up" | "down")) && !key.ctrl && !key.meta && !key.shift {
            if self.substring_search.is_none() {
                self.substring_search = Some(self.line[..self.cursor].to_vec());
            }
        } else if self.substring_search.is_some() {
            self.substring_search = None;
            if self.history.len() as isize == self.history_index {
                self.history_index = -1;
            }
        }
        match code_point_at(&key.sequence, 0) {
            Some(31) => return self.undo_(),
            Some(30) => return self.redo_(),
            _ => {}
        }
        if name == Some("escape") {
            return;
        }
        if key.ctrl && key.shift {
            match name {
                Some("backspace") => self.delete_line_left(),
                Some("delete") => self.delete_line_right(),
                _ => {}
            }
        } else if key.ctrl {
            match name {
                Some("c") => {
                    self.close();
                    self.reject("Aborted with Ctrl+C");
                }
                Some("h") => self.delete_left(),
                Some("d") => {
                    if self.cursor == 0 && self.line.is_empty() {
                        self.close();
                        self.reject("Aborted with Ctrl+D");
                    } else if self.cursor < self.line.len() {
                        self.delete_right();
                    }
                }
                Some("u") => self.delete_line_left(),
                Some("k") => self.delete_line_right(),
                Some("a") => self.move_cursor(isize::MIN),
                Some("e") => self.move_cursor(isize::MAX),
                Some("b") => self.move_cursor(-(char_length_left(&self.line, self.cursor) as isize)),
                Some("f") => self.move_cursor(char_length_at(&self.line, self.cursor) as isize),
                Some("l") => {
                    self.write_str("\x1b[1;1H\x1b[0J");
                    self.refresh_line();
                }
                Some("n") => self.history_next(),
                Some("p") => self.history_prev(),
                Some("y") => self.yank(),
                Some("z") => self.suspend(),
                Some("w" | "backspace") => self.delete_word_left(),
                Some("delete") => self.delete_word_right(),
                Some("left") => self.word_left(),
                Some("right") => self.word_right(),
                _ => {}
            }
        } else if key.meta {
            match name {
                Some("b") => self.word_left(),
                Some("f") => self.word_right(),
                Some("d" | "delete") => self.delete_word_right(),
                Some("backspace") => self.delete_word_left(),
                Some("y") => self.yank_pop(),
                _ => {}
            }
        } else {
            if self.saw_return_at.is_some() && name != Some("enter") {
                self.saw_return_at = None;
            }
            match name {
                Some("return") => {
                    self.saw_return_at = Some(Instant::now());
                    self.line_();
                }
                Some("enter") => {
                    if self.saw_return_at.is_none_or(|t| t.elapsed() > CRLF_DELAY) {
                        self.line_();
                    }
                    self.saw_return_at = None;
                }
                Some("backspace") => self.delete_left(),
                Some("delete") => self.delete_right(),
                Some("left") => self.move_cursor(-(char_length_left(&self.line, self.cursor) as isize)),
                Some("right") => self.move_cursor(char_length_at(&self.line, self.cursor) as isize),
                Some("home") => self.move_cursor(isize::MIN),
                Some("end") => self.move_cursor(isize::MAX),
                Some("up") => self.history_prev(),
                Some("down") => self.history_next(),
                _ => {
                    if let Some(s) = s.filter(|s| !s.is_empty()) {
                        let mut last = 0;
                        for (a, b) in line_endings(&s) {
                            self.insert_string(&s[last..a]);
                            self.line_();
                            last = b;
                        }
                        self.insert_string(&s[last..]);
                    }
                }
            }
        }
    }

    fn reject(&mut self, message: &str) {
        // kQuestionReject stays set after an answer: rejecting then is a no-op.
        if self.waiting {
            self.waiting = false;
            self.rejected = Some(message.into());
        }
    }

    /// Ctrl+Z: the terminal as it was, SIGTSTP; once continued, raw mode
    /// again, the line redrawn, and the input paused (bun's SIGCONT handler).
    fn suspend(&mut self) {
        #[cfg(unix)]
        {
            set_raw_mode(false);
            // SAFETY: sends SIGTSTP to this process.
            unsafe {
                libc::kill(libc::getpid(), libc::SIGTSTP);
            }
            self.paused = true;
            set_raw_mode(true);
            self.refresh_line();
        }
    }

    // ─────────────── display ───────────────

    /// kGetDisplayPos.
    fn display_pos(&self, s: &[u16]) -> (usize, usize) {
        let cols = columns();
        let mut offset = 0usize;
        let mut rows = 0usize;
        for c in code_points(s) {
            if c == [10] {
                rows += cols.map_or(0, |col| offset.div_ceil(col)).max(1);
                offset = 0;
                continue;
            }
            if c == [9] {
                offset += TAB_SIZE - offset % TAB_SIZE;
                continue;
            }
            let w = char_width(&c);
            if w <= 1 {
                offset += w;
            } else {
                if cols.is_some_and(|col| (offset + 1).is_multiple_of(col)) {
                    offset += 1;
                }
                offset += 2;
            }
        }
        match cols {
            Some(col) => (offset % col, rows + offset / col),
            None => (offset, rows),
        }
    }

    fn cursor_pos(&self) -> (usize, usize) {
        let before: U16s = [self.prompt.as_slice(), &self.line[..self.cursor]].concat();
        self.display_pos(&before)
    }

    /// kRefreshLine.
    fn refresh_line(&mut self) {
        let line: U16s = [self.prompt.as_slice(), &self.line].concat();
        let (line_cols, line_rows) = self.display_pos(&line);
        let (cur_cols, cur_rows) = self.cursor_pos();
        let mut o = String::new();
        if self.prev_rows > 0 {
            o += &format!("\x1b[{}A", self.prev_rows);
        }
        o += "\x1b[1G\x1b[0J";
        o += &text(&line);
        if line_cols == 0 {
            o.push(' ');
        }
        o += &format!("\x1b[{}G", cur_cols + 1);
        if line_rows > cur_rows {
            o += &format!("\x1b[{}A", line_rows - cur_rows);
        }
        self.write_str(&o);
        self.prev_rows = cur_rows;
    }

    /// `moveCursor(output, dx, 0)`.
    fn move_cursor_by(&self, dx: isize) {
        if dx < 0 {
            self.write_str(&format!("\x1b[{}D", -dx));
        } else if dx > 0 {
            self.write_str(&format!("\x1b[{dx}C"));
        }
    }

    /// kMoveCursor (`isize::MIN`/`MAX` for ∓Infinity).
    fn move_cursor(&mut self, dx: isize) {
        if dx == 0 {
            return;
        }
        let (old_cols, old_rows) = self.cursor_pos();
        let c = self.cursor as isize;
        self.cursor = c.saturating_add(dx).clamp(0, self.line.len() as isize) as usize;
        let (new_cols, new_rows) = self.cursor_pos();
        if old_rows == new_rows {
            self.move_cursor_by(new_cols as isize - old_cols as isize);
        } else {
            self.refresh_line();
        }
    }

    // ─────────────── editing ───────────────

    fn before_edit(&mut self) {
        self.undo.push((self.line.clone(), self.cursor));
        if self.undo.len() > UNDO_MAX {
            self.undo.remove(0);
        }
    }

    /// kInsertString.
    fn insert_string(&mut self, c: &[u16]) {
        self.before_edit();
        if !self.completion_enabled {
            self.line.splice(self.cursor..self.cursor, c.iter().copied());
            self.cursor += c.len();
            self.write(c);
            return;
        }
        if self.cursor < self.line.len() {
            self.line.splice(self.cursor..self.cursor, c.iter().copied());
            self.cursor += c.len();
            self.refresh_line();
        } else {
            let (_, old_rows) = self.cursor_pos();
            self.line.extend_from_slice(c);
            self.cursor += c.len();
            let (_, new_rows) = self.cursor_pos();
            if old_rows < new_rows {
                self.refresh_line();
            } else {
                self.write(c);
            }
        }
    }

    fn delete_left(&mut self) {
        if self.cursor > 0 && !self.line.is_empty() {
            self.before_edit();
            let n = char_length_left(&self.line, self.cursor);
            self.line.drain(self.cursor - n..self.cursor);
            self.cursor -= n;
            self.refresh_line();
        }
    }

    fn delete_right(&mut self) {
        if self.cursor < self.line.len() {
            self.before_edit();
            let n = char_length_at(&self.line, self.cursor).min(self.line.len() - self.cursor);
            self.line.drain(self.cursor..self.cursor + n);
            self.refresh_line();
        }
    }

    fn word_left(&mut self) {
        if self.cursor > 0 {
            let n = word_left_len(&reversed(&self.line[..self.cursor]));
            self.move_cursor(-(n as isize));
        }
    }

    fn word_right(&mut self) {
        if self.cursor < self.line.len() {
            let n = word_right_len(&self.line[self.cursor..], false);
            self.move_cursor(n as isize);
        }
    }

    fn delete_word_left(&mut self) {
        if self.cursor > 0 {
            self.before_edit();
            let n = word_left_len(&reversed(&self.line[..self.cursor]));
            let keep = self.cursor - n;
            self.line.drain(keep..self.cursor);
            self.cursor = keep;
            self.refresh_line();
        }
    }

    fn delete_word_right(&mut self) {
        if self.cursor < self.line.len() {
            self.before_edit();
            let n = word_right_len(&self.line[self.cursor..], true);
            self.line.drain(self.cursor..self.cursor + n);
            self.refresh_line();
        }
    }

    fn delete_line_left(&mut self) {
        self.before_edit();
        let del: U16s = self.line.drain(..self.cursor).collect();
        self.cursor = 0;
        self.push_kill_ring(del);
        self.refresh_line();
    }

    fn delete_line_right(&mut self) {
        self.before_edit();
        let del: U16s = self.line.drain(self.cursor..).collect();
        self.push_kill_ring(del);
        self.refresh_line();
    }

    fn push_kill_ring(&mut self, del: U16s) {
        if del.is_empty() || self.kill_ring.first() == Some(&del) {
            return;
        }
        self.kill_ring.insert(0, del);
        self.kill_ring_cursor = 0;
        self.kill_ring.truncate(KILL_RING_MAX);
    }

    fn yank(&mut self) {
        if !self.kill_ring.is_empty() {
            self.yanking = true;
            let s = self.kill_ring[self.kill_ring_cursor].clone();
            self.insert_string(&s);
        }
    }

    fn yank_pop(&mut self) {
        if !self.yanking || self.kill_ring.len() <= 1 {
            return;
        }
        let last = self.kill_ring[self.kill_ring_cursor].len();
        self.kill_ring_cursor = (self.kill_ring_cursor + 1) % self.kill_ring.len();
        let current = self.kill_ring[self.kill_ring_cursor].clone();
        let head_end = self.cursor.saturating_sub(last);
        let mut line = self.line[..head_end].to_vec();
        line.extend_from_slice(&current);
        line.extend_from_slice(&self.line[self.cursor..]);
        self.line = line;
        self.cursor = head_end + current.len();
        self.refresh_line();
    }

    fn undo_(&mut self) {
        if let Some((t, c)) = self.undo.pop() {
            self.redo.push((self.line.clone(), self.cursor));
            self.line = t;
            self.cursor = c;
            self.refresh_line();
        }
    }

    fn redo_(&mut self) {
        if let Some((t, c)) = self.redo.pop() {
            self.undo.push((self.line.clone(), self.cursor));
            self.line = t;
            self.cursor = c;
            self.refresh_line();
        }
    }

    // ─────────────── history ───────────────

    /// The history manager's addHistory: the line, kept (once, at the top)
    /// unless it is empty or blank.
    fn add_history(&mut self) -> U16s {
        let line = self.line.clone();
        if line.is_empty() {
            return Vec::new();
        }
        if line.iter().all(|u| is_js_space(*u)) {
            return line;
        }
        if self.history.first() != Some(&line) {
            self.history.insert(0, line.clone());
            self.history.truncate(HISTORY_SIZE);
        }
        self.history_index = -1;
        line
    }

    fn history_prev(&mut self) {
        let len = self.history.len() as isize;
        if self.history_index == len || len == 0 {
            return;
        }
        let search = self.substring_search.clone().unwrap_or_default();
        let mut index = self.history_index + 1;
        while index < len && (!self.history[index as usize].starts_with(&search) || self.line == self.history[index as usize]) {
            index += 1;
        }
        self.history_index = index;
        let line = if index == len { search } else { self.history[index as usize].clone() };
        self.before_edit();
        self.line = line;
        self.cursor = self.line.len();
        self.refresh_line();
    }

    fn history_next(&mut self) {
        if self.history_index <= -1 || self.history.is_empty() {
            return;
        }
        let search = self.substring_search.clone().unwrap_or_default();
        let mut index = self.history_index - 1;
        while index >= 0 && (!self.history[index as usize].starts_with(&search) || self.line == self.history[index as usize]) {
            index -= 1;
        }
        self.history_index = index;
        let line = if index == -1 { search } else { self.history[index as usize].clone() };
        self.before_edit();
        self.line = line;
        self.cursor = self.line.len();
        self.refresh_line();
    }

    /// kLine: the line ends; the question gets it.
    fn line_(&mut self) {
        let line = self.add_history();
        self.undo.clear();
        self.redo.clear();
        // clearLine.
        self.move_cursor(isize::MAX);
        self.write_str("\r\n");
        self.line.clear();
        self.cursor = 0;
        self.prev_rows = 0;
        self.on_line(line);
    }
}

/// `lineEnding` (`/\r?\n|\r(?!\n)| | /g`): every match's start and end.
fn line_endings(s: &[u16]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < s.len() {
        match s[i] {
            13 if s.get(i + 1) == Some(&10) => {
                out.push((i, i + 2));
                i += 2;
                continue;
            }
            13 | 10 | 0x2028 | 0x2029 => out.push((i, i + 1)),
            _ => {}
        }
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// (what is emitted, the key's name, ctrl, meta, shift).
    type Emitted = (Option<String>, Option<String>, bool, bool, bool);

    fn keys(input: &str) -> Vec<Emitted> {
        let mut pending: Vec<U16s> = Vec::new();
        let mut out = Vec::new();
        for c in code_points(&u16s(input)) {
            pending.push(c);
            while let Some((n, e)) = emit_keys(&pending) {
                pending.drain(..n);
                if let Some((s, k)) = e {
                    out.push((s.map(|s| text(&s)), k.name, k.ctrl, k.meta, k.shift));
                }
                if pending.is_empty() {
                    break;
                }
            }
        }
        out
    }

    #[test]
    fn keys_as_emit_keys_names_them() {
        let k = keys("aB1\r\x7f\x03\x1b[A\x1b[3~\x1bb\x1b[1;5D é");
        let names: Vec<_> = k.iter().map(|k| k.1.clone().unwrap_or_default()).collect();
        assert_eq!(names, ["a", "b", "1", "return", "backspace", "c", "up", "delete", "b", "left", "space", ""]);
        assert!(k[1].4 && k[5].2 && k[8].3 && k[9].2);
        assert_eq!(k[11].0.as_deref(), Some("é"));
        assert_eq!(k[6].0, None);
    }

    #[test]
    fn words() {
        assert_eq!(word_left_len(&u16s("  cba xyz")), 5);
        assert_eq!(word_left_len(&u16s("--.a")), 3);
        assert_eq!(word_right_len(&u16s("abc  def"), false), 5);
        assert_eq!(word_right_len(&u16s("-- abc"), false), 3);
        assert_eq!(word_right_len(&u16s("-- abc"), true), 3);
        assert_eq!(word_right_len(&u16s("- -abc"), true), 3);
        assert_eq!(word_right_len(&u16s("- -abc"), false), 2);
    }

    #[test]
    fn endings() {
        assert_eq!(line_endings(&u16s("a\r\nb\rc\nd\u{2028}")), vec![(1, 3), (4, 5), (6, 7), (8, 9)]);
    }

    #[test]
    fn decoder_keeps_a_split_character() {
        let mut d = Decoder::default();
        let e = "é".as_bytes();
        assert_eq!(d.write(&[b'a', e[0]]), "a");
        assert_eq!(d.write(&[e[1], b'b']), "éb");
        assert_eq!(d.write(&[0xff]), "\u{fffd}");
    }
}
