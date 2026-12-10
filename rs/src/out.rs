//! stdout and stderr as the TypeScript CLI writes them (ts/stdout.ts), and the
//! hand-back to the JavaScript.
//!
//! - A line is written whole or the process ends: a reader that went away
//!   (EPIPE) exits 141 like a shell's SIGPIPE; any other write error says so on
//!   stderr (for stdout) and exits 1.
//! - On a terminal, stderr looks like bun's `console.error`: red, unless
//!   NO_COLOR is set to something. The JavaScript is started with bun when bun
//!   is installed, and with node (no colour) otherwise.
//! - stderr is held back until the command commits to answering natively.
//!   Until then it may still hand the invocation to the JavaScript, which will
//!   print those lines itself; holding them means they are not printed twice.
//!   A command that prints to stdout before its last chance to hand back holds
//!   those lines as well (`out_held`); both streams keep their order.

use std::cell::RefCell;
use std::io::{IsTerminal, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use std::time::Instant;

const EPIPE_EXIT: i32 = 141;

struct State {
    /// Lines not written yet, with their file descriptor (1 or 2); `None`
    /// once committed.
    held: Option<Vec<(i32, String)>>,
    /// The Slack method of the write that was sent, if one was: from then on
    /// nothing may be handed back, or the JavaScript would send it again.
    wrote: Option<String>,
    /// Whether a line reached stdout: from then on nothing may be handed
    /// back either, or the JavaScript would print it again.
    printed: bool,
}

thread_local! {
    static STATE: RefCell<State> = const { RefCell::new(State { held: Some(Vec::new()), wrote: None, printed: false }) };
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

/// `process.once("exit", f)`: `f` runs when the command ends — `exit`, a
/// failed write of the output, or before the hand-back (the JavaScript then
/// runs as this same process, and must not find what `f` cleans up).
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

fn write_all(fd: i32, bytes: &[u8]) {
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
    commit();
    let text = if coloured() { "\x1b[0m\x1b[33mnull\x1b[0m\n" } else { "null\n" };
    write_all(2, text.as_bytes());
}

/// Holds the line for `fd` until the command commits; `false` once it has.
fn hold(fd: i32, line: &str) -> bool {
    STATE.with(|s| match s.borrow_mut().held.as_mut() {
        Some(h) => {
            h.push((fd, line.to_string()));
            true
        }
        None => false,
    })
}

/// The held fd of a line written to stderr as it is (`process.stderr.write`).
const PLAIN_STDERR: i32 = 3;

fn write_line(fd: i32, line: &str) {
    if fd == 1 {
        STATE.with(|s| s.borrow_mut().printed = true);
        write_all(1, format!("{line}\n").as_bytes());
    } else if fd == PLAIN_STDERR {
        write_all(2, format!("{line}\n").as_bytes());
    } else {
        write_all(2, stderr_text(line).as_bytes());
    }
}

/// `console.error(line)`.
pub fn err(line: &str) {
    if !hold(2, line) {
        write_line(2, line);
    }
}

/// `process.stderr.write(line + "\n")`: stderr, never coloured.
pub fn err_plain(line: &str) {
    if !hold(PLAIN_STDERR, line) {
        write_line(PLAIN_STDERR, line);
    }
}

/// `console.log(line)` from a command that may still hand the invocation back
/// after it: held, with stderr, until the command commits.
pub fn out_held(line: &str) {
    if !hold(1, line) {
        write_line(1, line);
    }
}

/// From here on the command answers natively: write what was held.
pub fn commit() {
    let held = STATE.with(|s| s.borrow_mut().held.take()).unwrap_or_default();
    for (fd, line) in held {
        write_line(fd, &line);
    }
}

/// `console.log(line)`.
pub fn out(line: &str) {
    commit();
    write_line(1, line);
}

/// `process.stdout.write(text)`: what readline writes (prompts, echo,
/// cursor movement), no newline added.
pub fn raw(text: &str) {
    commit();
    STATE.with(|s| s.borrow_mut().printed = true);
    write_all(1, text.as_bytes());
}

/// `process.exit(code)`. Its "exit" listeners in ts/cli.ts' order: the
/// update notice (main() registers it first), the timing line, the command's.
pub fn exit(code: i32) -> ! {
    commit();
    crate::finish_updates();
    timing_exit();
    run_at_exit();
    crate::readline::restore_terminal();
    std::process::exit(code)
}

/// About to send a write (`method`): commits, and from here on a hand-back
/// is impossible. The failures after it are the TypeScript's own texts (no
/// answer, an answer that is not JSON: rs/src/api.rs); `write_failed` is only
/// for what the JavaScript would still report in its runtime's words (an
/// answer that is JSON to bun but not to serde, a `null` answer), so that
/// such a case never becomes a second write.
pub fn commit_write(method: &str) {
    commit();
    crate::js_fallback::commit();
    STATE.with(|s| s.borrow_mut().wrote = Some(method.to_string()));
}

/// Has a write been sent (`commit_write`)? From then on nothing is handed back.
pub fn wrote() -> bool {
    STATE.with(|s| s.borrow().wrote.is_some())
}

/// Is the hand-back gone: a write sent, or something on stdout (a line, a
/// prompt)? `hand_back` then ends the command instead, so a failure the
/// TypeScript reports in words of its own is better reported here.
pub fn past_hand_back() -> bool {
    STATE.with(|s| {
        let s = s.borrow();
        s.wrote.is_some() || s.printed
    })
}

/// What a native command says, after a write, where the JavaScript's report
/// would come from its runtime.
pub fn write_failed(method: &str) -> String {
    format!("slack: {method} was sent, but what followed can only be reported by the JavaScript; to see that report, run the command again with SLACK_HUB_NO_NATIVE=1")
}

/// Hand this invocation to the JavaScript, unchanged. Only before anything
/// reached stdout. What was held is dropped, since the JavaScript prints it
/// again; lines already written to stderr (a rate-limit wait) will appear
/// twice. After a write (`commit_write`) it ends the command with exit code
/// 1 instead; after a line reached stdout (a command printing as it goes,
/// held lines committed by a rate-limit wait) too, rather than have the
/// JavaScript print it all again.
pub fn hand_back() -> ! {
    if let Some(method) = STATE.with(|s| s.borrow().wrote.clone()) {
        err(&write_failed(&method));
        exit(1);
    }
    if STATE.with(|s| s.borrow().printed) {
        err("slack: the output above is incomplete, and only the JavaScript can answer the rest; to see it all, run the command again with SLACK_HUB_NO_NATIVE=1");
        exit(1);
    }
    STATE.with(|s| s.borrow_mut().held = None);
    run_at_exit();
    crate::readline::restore_terminal();
    crate::js_fallback::run(crate::JS_ENTRY)
}
