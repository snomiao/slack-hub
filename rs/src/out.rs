//! stdout and stderr as the TypeScript CLI writes them (ts/stdout.ts).
//!
//! - A line is written whole or the process ends: a reader that went away
//!   (EPIPE) exits 141 like a shell's SIGPIPE; any other write error says so on
//!   stderr (for stdout) and exits 1.
//! - On a terminal, stderr looks like bun's `console.error`: red, unless
//!   NO_COLOR is set to something, and only where bun is installed (as the
//!   TypeScript, which ran under bun where it was and under node otherwise).

use std::cell::RefCell;
use std::io::{IsTerminal, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use std::time::Instant;

const EPIPE_EXIT: i32 = 141;

thread_local! {
    /// What runs when the process ends (`process.once("exit", f)`).
    static AT_EXIT: RefCell<Vec<Box<dyn FnOnce()>>> = const { RefCell::new(Vec::new()) };
}

/// When the process started: bun's `performance.now()` counts from there.
static STARTED: OnceLock<Instant> = OnceLock::new();

/// SLACK_HUB_TIMING=1 (after the dotenv files): ts/cli.ts main() then
/// prints one line per Slack call and one when the process exits (from
/// whichever thread ends it: `tail`'s SIGINT).
static TIMING: AtomicBool = AtomicBool::new(false);

/// The first thing main() does: the clock `timing` lines count from.
pub fn start_clock() {
    STARTED.get_or_init(Instant::now);
}

/// `hubEnv("TIMING") === "1"`, as main() reads it once the dotenv files are
/// loaded: from then on every exit says when it happened.
pub fn set_timing(on: bool) {
    TIMING.store(on, Ordering::SeqCst);
}

/// `slack-hub timing: <seconds since start>s <what>` on stderr, under
/// SLACK_HUB_TIMING=1 (ts/slack.ts timing, and main()'s exit line).
pub fn timing(what: &str) {
    if TIMING.load(Ordering::SeqCst) {
        err(&timing_line(what));
    }
}

fn timing_line(what: &str) -> String {
    let secs = STARTED.get().map_or(0.0, |t| t.elapsed().as_secs_f64());
    format!("slack-hub timing: {secs:.2}s {what}")
}

/// main()'s `process.on("exit")` under SLACK_HUB_TIMING=1: registered before
/// any command's own, so it runs first. Once. For an exit that does not go
/// through `exit` (a signal's, on another thread), call it first.
pub fn timing_exit() {
    if TIMING.swap(false, Ordering::SeqCst) {
        let _ = std::io::stderr().write_all(stderr_text(&timing_line("exit")).as_bytes());
    }
}

/// `process.once("exit", f)`: `f` runs when the command ends — `exit`, or a
/// failed write of the output.
pub fn at_exit(f: impl FnOnce() + 'static) {
    AT_EXIT.with(|h| h.borrow_mut().push(Box::new(f)));
}

/// Every `at_exit` hook, once, in the order they were added.
fn run_at_exit() {
    let hooks = AT_EXIT.with(|h| std::mem::take(&mut *h.borrow_mut()));
    for f in hooks {
        f();
    }
}

/// The error's code as Node names it (`err.code`): the errno's symbol.
fn errno_name(e: &std::io::Error) -> String {
    #[cfg(target_os = "linux")]
    const NAMES: &[(i32, &str)] = &[
        (1, "EPERM"), (2, "ENOENT"), (4, "EINTR"), (5, "EIO"), (6, "ENXIO"), (9, "EBADF"), (11, "EAGAIN"), (12, "ENOMEM"),
        (13, "EACCES"), (14, "EFAULT"), (16, "EBUSY"), (22, "EINVAL"), (27, "EFBIG"), (28, "ENOSPC"), (29, "ESPIPE"),
        (30, "EROFS"), (32, "EPIPE"), (88, "ENOTSOCK"), (100, "ENETDOWN"), (103, "ECONNABORTED"), (104, "ECONNRESET"),
        (107, "ENOTCONN"), (108, "ESHUTDOWN"), (110, "ETIMEDOUT"), (113, "EHOSTUNREACH"), (122, "EDQUOT"),
    ];
    #[cfg(target_os = "macos")]
    const NAMES: &[(i32, &str)] = &[
        (1, "EPERM"), (2, "ENOENT"), (4, "EINTR"), (5, "EIO"), (6, "ENXIO"), (9, "EBADF"), (12, "ENOMEM"), (13, "EACCES"),
        (14, "EFAULT"), (16, "EBUSY"), (22, "EINVAL"), (27, "EFBIG"), (28, "ENOSPC"), (29, "ESPIPE"), (30, "EROFS"),
        (32, "EPIPE"), (35, "EAGAIN"), (38, "ENOTSOCK"), (50, "ENETDOWN"), (53, "ECONNABORTED"), (54, "ECONNRESET"),
        (57, "ENOTCONN"), (58, "ESHUTDOWN"), (60, "ETIMEDOUT"), (65, "EHOSTUNREACH"), (69, "EDQUOT"),
    ];
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    const NAMES: &[(i32, &str)] = &[];
    e.raw_os_error()
        .and_then(|n| NAMES.iter().find(|(k, _)| *k == n))
        .map_or_else(|| e.to_string(), |(_, name)| (*name).to_string())
}

/// ts/stdout.ts writeAll: every byte, waiting while the other end of a
/// non-blocking pipe (or terminal) is full, and going on from what it took.
#[cfg(unix)]
fn write_through(fd: i32, mut bytes: &[u8]) -> std::io::Result<()> {
    while !bytes.is_empty() {
        // SAFETY: writing from a valid buffer of that length.
        let n = unsafe { libc::write(fd, bytes.as_ptr().cast(), bytes.len()) };
        if n > 0 {
            bytes = &bytes[n as usize..];
            continue;
        }
        if n == 0 {
            return Err(std::io::ErrorKind::WriteZero.into());
        }
        let e = std::io::Error::last_os_error();
        match e.kind() {
            std::io::ErrorKind::Interrupted => {}
            std::io::ErrorKind::WouldBlock => {
                let mut p = libc::pollfd { fd, events: libc::POLLOUT, revents: 0 };
                // SAFETY: one pollfd, valid for the call. Its answer does not
                // matter: the write says what is wrong.
                unsafe { libc::poll(&mut p, 1, 50) };
            }
            _ => return Err(e),
        }
    }
    Ok(())
}

fn write_all(fd: i32, bytes: &[u8]) {
    #[cfg(unix)]
    let result = write_through(fd, bytes);
    #[cfg(not(unix))]
    let result = if fd == 1 {
        let mut o = std::io::stdout().lock();
        o.write_all(bytes).and_then(|()| o.flush())
    } else {
        let mut e = std::io::stderr().lock();
        e.write_all(bytes).and_then(|()| e.flush())
    };
    if let Err(e) = result {
        if e.kind() == std::io::ErrorKind::BrokenPipe {
            timing_exit();
            run_at_exit();
            std::process::exit(EPIPE_EXIT);
        }
        if fd != 2 {
            let _ = std::io::stderr().write_all(format!("slack: cannot write output ({}); output is incomplete\n", errno_name(&e)).as_bytes());
        }
        timing_exit();
        run_at_exit();
        std::process::exit(1);
    }
}

fn bun_on_path() -> bool {
    let Some(path) = std::env::var_os("PATH") else { return false };
    let names: &[&str] = if cfg!(windows) { &["bun.exe", "bun.cmd", "bun"] } else { &["bun"] };
    std::env::split_paths(&path).any(|dir| names.iter().any(|n| dir.join(n).is_file()))
}

fn coloured() -> bool {
    std::io::stderr().is_terminal() && std::env::var_os("NO_COLOR").is_none_or(|v| v.is_empty()) && bun_on_path()
}

fn stderr_text(line: &str) -> String {
    if coloured() {
        format!("\x1b[0m\x1b[31m{line}\x1b[0m\n")
    } else {
        format!("{line}\n")
    }
}

/// `console.error(null)`: where bun colours text red, it writes `null` yellow.
pub fn err_null() {
    let text = if coloured() { "\x1b[0m\x1b[33mnull\x1b[0m\n" } else { "null\n" };
    write_all(2, text.as_bytes());
}

/// The fd of a line written to stderr as it is (`process.stderr.write`).
const PLAIN_STDERR: i32 = 3;

fn write_line(fd: i32, line: &str) {
    if fd == 1 {
        write_all(1, format!("{line}\n").as_bytes());
    } else if fd == PLAIN_STDERR {
        write_all(2, format!("{line}\n").as_bytes());
    } else {
        write_all(2, stderr_text(line).as_bytes());
    }
}

/// `console.error(line)`.
pub fn err(line: &str) {
    write_line(2, line);
}

/// `process.stderr.write(line + "\n")`: stderr, never coloured.
pub fn err_plain(line: &str) {
    write_line(PLAIN_STDERR, line);
}

/// `console.log(line)`.
pub fn out(line: &str) {
    write_line(1, line);
}

/// `process.stdout.write(text)`: what readline writes (prompts, echo,
/// cursor movement), no newline added.
pub fn raw(text: &str) {
    write_all(1, text.as_bytes());
}

/// `process.exit(code)`. Its "exit" listeners in ts/cli.ts' order: the
/// update notice (main() registers it first), the timing line, the command's.
pub fn exit(code: i32) -> ! {
    crate::finish_updates();
    timing_exit();
    run_at_exit();
    crate::readline::restore_terminal();
    std::process::exit(code)
}

