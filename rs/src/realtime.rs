//! What the long-running commands (`stream`, `tail`, `inbox listen`,
//! `agent run`) run on (I15): the clock as `Date.now()`, SIGINT/SIGTERM
//! caught as bun's `process.on("SIGINT", …)` catches them, sleeps that a
//! signal (or another thread with news) cuts short, as an aborted
//! `setTimeout` promise is, and ts/stream.ts phiDelay.
//!
//! A command waits on one condition variable, the bell: a caught signal
//! rings it, and so does any thread that has queued something for the main
//! thread (a relay bell, a child's exit). The main thread does all the
//! printing, since rs/src/out.rs keeps its state per thread.
//!
//! Windows has no signals but console control events, which libuv (bun's
//! process.on there) turns into SIGINT (Ctrl+C), SIGBREAK (Ctrl+Break) and
//! SIGHUP (the console closing): the TypeScript's SIGINT handlers see Ctrl+C
//! only, and so do the binary's.

use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::Duration;

/// `Date.now()`: milliseconds since the epoch, whole.
pub fn now_ms() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_millis() as f64)
}

/// `Math.round(x)`: halves go up.
pub fn js_round(x: f64) -> f64 {
    let f = x.floor();
    if x - f >= 0.5 {
        f + 1.0
    } else {
        f
    }
}

/// ts/stream.ts PHI.
pub const PHI: f64 = 1.618;

/// ts/stream.ts phiDelay: `min(cap, round(base·φ^(attempt-1)))`.
pub fn phi_delay(attempt: f64, base_ms: f64, cap_ms: f64) -> f64 {
    cap_ms.min(js_round(base_ms * PHI.powf(0f64.max(attempt - 1.0))))
}

/// What `setTimeout` waits for a delay: whole milliseconds, a delay under
/// 1 ms (or past 2^31-1 ms, or not a number) being 1 ms.
pub fn timer_ms(ms: f64) -> f64 {
    if (1.0..=2_147_483_647.0).contains(&ms) {
        ms.floor()
    } else {
        1.0
    }
}

/// What bun prints when `setTimeout` is given a delay it cannot use (it
/// waits 1 ms then, `timer_ms`), in its words: an overflow every time, a
/// negative delay or NaN once per process, and after the first warning the
/// hint to trace it. Called where the TypeScript passes a delay the user
/// chose (`tail --interval`, `stream --interval` and `--reconcile`).
pub fn warn_timer(ms: f64) {
    use std::sync::atomic::AtomicBool;
    static ANY: AtomicBool = AtomicBool::new(false);
    static NEGATIVE: AtomicBool = AtomicBool::new(false);
    static NAN: AtomicBool = AtomicBool::new(false);
    let what = if ms.is_nan() {
        if NAN.swap(true, Ordering::SeqCst) {
            return;
        }
        "TimeoutNaNWarning: NaN is not a number.".to_string()
    } else if ms > 2_147_483_647.0 {
        format!("TimeoutOverflowWarning: {} does not fit into a 32-bit signed integer.", crate::js::num_to_string(ms))
    } else if ms < 0.0 {
        if NEGATIVE.swap(true, Ordering::SeqCst) {
            return;
        }
        format!("TimeoutNegativeWarning: {} is a negative number.", crate::js::num_to_string(ms))
    } else {
        return;
    };
    let mut text = format!("({}:{}) {what}\nTimeout duration was set to 1.", "node", std::process::id());
    if !ANY.swap(true, Ordering::SeqCst) {
        text.push_str("\n(Use `bun --trace-warnings ...` to show where the warning was created)");
    }
    crate::out::err_plain(&text);
}

// ─────────────────────────────── the bell ───────────────────────────────

/// How many times the bell has rung.
static RINGS: Mutex<u64> = Mutex::new(0);
static BELL: Condvar = Condvar::new();

/// Wakes whatever waits on the bell (`wait_until`).
pub fn ring() {
    let mut n = RINGS.lock().unwrap_or_else(|p| p.into_inner());
    *n += 1;
    BELL.notify_all();
}

/// The bell's count, to wait for the next ring after it (`wait_until`).
pub fn rings() -> u64 {
    *RINGS.lock().unwrap_or_else(|p| p.into_inner())
}

/// Waits until the bell rings past `seen` (see `rings`) or `deadline_ms`
/// (`now_ms`) passes, whichever comes first; `true` when it rang.
pub fn wait_until(seen: u64, deadline_ms: f64) -> bool {
    let mut n = RINGS.lock().unwrap_or_else(|p| p.into_inner());
    loop {
        if *n != seen {
            return true;
        }
        let left = deadline_ms - now_ms();
        if left <= 0.0 {
            return false;
        }
        n = BELL.wait_timeout(n, Duration::from_millis(left.ceil() as u64)).unwrap_or_else(|p| p.into_inner()).0;
    }
}

/// `await sleep(ms, signal)`: `ms` as setTimeout takes it, cut short by a
/// caught signal.
pub fn sleep(ms: f64) {
    let deadline = now_ms() + timer_ms(ms);
    loop {
        let seen = rings();
        if stopped().is_some() || !wait_until(seen, deadline) {
            return;
        }
    }
}

// ─────────────────────────────── signals ───────────────────────────────

/// SIGINT, numbered as `os.constants.signals` numbers it on every platform.
pub const SIGINT: i32 = 2;
/// SIGTERM, likewise.
pub const SIGTERM: i32 = 15;
#[cfg(unix)]
const _: () = assert!(SIGINT == libc::SIGINT && SIGTERM == libc::SIGTERM);

/// The first caught signal (0: none).
static CAUGHT: AtomicI32 = AtomicI32::new(0);
/// The write end of the pipe the handler reports through (-1: none yet).
#[cfg(unix)]
static PIPE_W: AtomicI32 = AtomicI32::new(-1);
/// What each caught signal runs, on the helper thread.
static ACTION: Mutex<Option<fn(i32)>> = Mutex::new(None);

/// Whether a caught signal is left to the command to act on (`catch` without
/// an action): a request it waits on is then given up on (`stopping`).
static LEFT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// When the first signal left to the command came.
static FIRST: Mutex<Option<std::time::Instant>> = Mutex::new(None);
/// How long after a signal an answer on its way is still waited for.
const GRACE: Duration = Duration::from_secs(2);
/// A second signal sooner than this is the same one: a terminal sends Ctrl+C
/// to the whole group, and a launcher may pass its own on.
const AGAIN: Duration = Duration::from_millis(1000);

/// Whether signals are caught and left to the command.
pub fn interruptible() -> bool {
    LEFT.load(Ordering::SeqCst)
}

/// Whether the command was asked to stop and its grace is over.
pub fn stopping() -> bool {
    FIRST.lock().unwrap_or_else(|p| p.into_inner()).is_some_and(|at| at.elapsed() >= GRACE)
}

/// A signal nothing else acts on, on the helper thread: the first is the
/// command's, which stops where it can; a second ends the process there and
/// then, whatever the main thread is busy with.
fn left(sig: i32) {
    let mut first = FIRST.lock().unwrap_or_else(|p| p.into_inner());
    match *first {
        None => *first = Some(std::time::Instant::now()),
        Some(at) if at.elapsed() >= AGAIN => std::process::exit(128 + sig),
        Some(_) => {}
    }
}

/// The signal caught first, if one was.
pub fn stopped() -> Option<i32> {
    match CAUGHT.load(Ordering::SeqCst) {
        0 => None,
        s => Some(s),
    }
}

#[cfg(unix)]
extern "C" fn on_signal(sig: libc::c_int) {
    // Only what a signal handler may do: an atomic, and write(2).
    let _ = CAUGHT.compare_exchange(0, sig, Ordering::SeqCst, Ordering::SeqCst);
    let fd = PIPE_W.load(Ordering::SeqCst);
    if fd >= 0 {
        let b = sig as u8;
        // SAFETY: writing one byte from a valid buffer to a pipe we own.
        unsafe { libc::write(fd, (&b as *const u8).cast(), 1) };
    }
}

/// `process.on(<each of sigs>, …)`: the signals are caught from here on
/// (`stopped`, the bell), and each one caught runs `action` with its number
/// on a helper thread (`None`: nothing more). A command that has to stop at
/// once (`tail`'s `process.exit(0)`) does it there.
#[cfg(unix)]
pub fn catch(sigs: &[i32], action: Option<fn(i32)>) {
    *ACTION.lock().unwrap_or_else(|p| p.into_inner()) = Some(action.unwrap_or(left));
    LEFT.store(action.is_none(), Ordering::SeqCst);
    if PIPE_W.load(Ordering::SeqCst) < 0 {
        let mut fds = [0 as libc::c_int; 2];
        // SAFETY: pipe(2) fills the two descriptors.
        if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
            return;
        }
        PIPE_W.store(fds[1], Ordering::SeqCst);
        let r = fds[0];
        std::thread::spawn(move || loop {
            let mut b = 0u8;
            // SAFETY: reading one byte into a valid buffer.
            let n = unsafe { libc::read(r, (&mut b as *mut u8).cast(), 1) };
            if n == 1 {
                // The action first: one that exits must not let a woken
                // main thread do one more thing.
                let action = *ACTION.lock().unwrap_or_else(|p| p.into_inner());
                if let Some(f) = action {
                    f(i32::from(b));
                }
                ring();
            } else if n == 0 {
                return;
            }
        });
    }
    for &s in sigs {
        // SAFETY: installing a handler that only touches atomics and write(2).
        unsafe {
            let mut sa: libc::sigaction = std::mem::zeroed();
            sa.sa_sigaction = on_signal as extern "C" fn(libc::c_int) as libc::sighandler_t;
            sa.sa_flags = libc::SA_RESTART;
            libc::sigemptyset(&mut sa.sa_mask);
            libc::sigaction(s, &sa, std::ptr::null_mut());
        }
    }
}

/// `process.removeListener`: the signals do what they do by default again.
#[cfg(unix)]
pub fn release(sigs: &[i32]) {
    for &s in sigs {
        // SAFETY: restoring the default disposition.
        unsafe { libc::signal(s, libc::SIG_DFL) };
    }
}

/// The signals `catch` catches, one bit each (`1 << sig`).
#[cfg(windows)]
static CAUGHT_SIGS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
/// Whether `on_console` is registered (it stays so; `CAUGHT_SIGS` decides).
#[cfg(windows)]
static HANDLER: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Held while a caught event runs its action, one at a time as the Unix
/// helper thread runs them: Windows gives every event a thread of its own.
#[cfg(windows)]
static TURN: Mutex<()> = Mutex::new(());

/// `sig`'s bit in `CAUGHT_SIGS` (none past 31).
#[cfg(windows)]
fn bit(sig: i32) -> u32 {
    u32::try_from(sig).ok().filter(|&s| s < 32).map_or(0, |s| 1 << s)
}

/// The console control handler, on the thread Windows starts for the event:
/// one standing for a caught signal is handled here, any other goes on to
/// the next handler (in the end the default, ExitProcess). libuv, which bun's
/// process.on uses there, makes Ctrl+C SIGINT, Ctrl+Break SIGBREAK and
/// closing the console SIGHUP, and leaves logging off and shutting down
/// alone; the TypeScript listens for SIGINT and SIGTERM only, so Ctrl+C is
/// the one event it handles, and every other ends it as Windows does.
#[cfg(windows)]
unsafe extern "system" fn on_console(event: u32) -> win32::Bool {
    let sig = match event {
        win32::CTRL_C_EVENT => SIGINT,
        _ => return 0,
    };
    if CAUGHT_SIGS.load(Ordering::SeqCst) & bit(sig) == 0 {
        return 0;
    }
    let _ = CAUGHT.compare_exchange(0, sig, Ordering::SeqCst, Ordering::SeqCst);
    {
        let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
        // The action first, as on Unix: one that exits must not let a woken
        // main thread do one more thing.
        let action = *ACTION.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(f) = action {
            f(sig);
        }
        ring();
    }
    1
}

/// `process.on(<each of sigs>, …)`: the signals are caught from here on
/// (`stopped`, the bell), and each one caught runs `action` with its number
/// on the event's thread (`None`: nothing more). A command that has to stop
/// at once (`tail`'s `process.exit(0)`) does it there.
#[cfg(windows)]
pub fn catch(sigs: &[i32], action: Option<fn(i32)>) {
    *ACTION.lock().unwrap_or_else(|p| p.into_inner()) = Some(action.unwrap_or(left));
    LEFT.store(action.is_none(), Ordering::SeqCst);
    for &s in sigs {
        CAUGHT_SIGS.fetch_or(bit(s), Ordering::SeqCst);
    }
    if !HANDLER.swap(true, Ordering::SeqCst) {
        // SAFETY: registering a handler routine that lives as long as the program.
        unsafe { win32::SetConsoleCtrlHandler(Some(on_console), 1) };
    }
}

/// `process.removeListener`: the signals do what they do by default again.
#[cfg(windows)]
pub fn release(sigs: &[i32]) {
    for &s in sigs {
        CAUGHT_SIGS.fetch_and(!bit(s), Ordering::SeqCst);
    }
}

/// What the long-running commands use of kernel32 (which std links already).
#[cfg(windows)]
#[allow(non_snake_case, clippy::upper_case_acronyms)]
pub mod win32 {
    pub type Handle = *mut core::ffi::c_void;
    pub type Bool = i32;

    pub const CTRL_C_EVENT: u32 = 0;

    pub const PROCESS_TERMINATE: u32 = 0x0001;
    pub const PROCESS_QUERY_INFORMATION: u32 = 0x0400;
    pub const SYNCHRONIZE: u32 = 0x0010_0000;
    pub const STILL_ACTIVE: u32 = 259;
    pub const ERROR_ACCESS_DENIED: i32 = 5;
    pub const ERROR_PRIVILEGE_NOT_HELD: i32 = 1314;
    pub const INFINITE: u32 = u32::MAX;

    #[link(name = "kernel32")]
    extern "system" {
        pub fn SetConsoleCtrlHandler(handler: Option<unsafe extern "system" fn(u32) -> Bool>, add: Bool) -> Bool;
        pub fn OpenProcess(access: u32, inherit: Bool, pid: u32) -> Handle;
        pub fn GetExitCodeProcess(process: Handle, code: *mut u32) -> Bool;
        pub fn WaitForSingleObject(handle: Handle, ms: u32) -> u32;
        pub fn CloseHandle(handle: Handle) -> Bool;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phi_backoff_as_the_typescript() {
        let d: Vec<f64> = (1..=6).map(|a| phi_delay(a as f64, 2000.0, 300_000.0)).collect();
        assert_eq!(d, [2000.0, 3236.0, 5236.0, 8472.0, 13707.0, 22178.0]);
        assert_eq!(phi_delay(0.0, 1500.0, 60_000.0), 1500.0);
        assert_eq!(phi_delay(30.0, 2000.0, 60_000.0), 60_000.0);
    }

    #[test]
    fn timers_as_set_timeout() {
        assert_eq!(timer_ms(0.0), 1.0);
        assert_eq!(timer_ms(-5.0), 1.0);
        assert_eq!(timer_ms(f64::NAN), 1.0);
        assert_eq!(timer_ms(3e9), 1.0);
        assert_eq!(timer_ms(1500.7), 1500.0);
    }

    #[test]
    fn the_bell_wakes_a_waiter() {
        let seen = rings();
        let t = std::thread::spawn(|| {
            std::thread::sleep(Duration::from_millis(20));
            ring();
        });
        assert!(wait_until(seen, now_ms() + 5000.0));
        t.join().unwrap();
        assert!(!wait_until(rings(), now_ms() + 10.0));
    }
}
