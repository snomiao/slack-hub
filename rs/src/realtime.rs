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

// Windows hands these commands back: what only they use is unused there.
#![cfg_attr(not(unix), allow(dead_code, unused_imports))]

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

/// The first caught signal (0: none).
static CAUGHT: AtomicI32 = AtomicI32::new(0);
/// The write end of the pipe the handler reports through (-1: none yet).
static PIPE_W: AtomicI32 = AtomicI32::new(-1);
/// What each caught signal runs, on the helper thread.
static ACTION: Mutex<Option<fn(i32)>> = Mutex::new(None);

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
    *ACTION.lock().unwrap_or_else(|p| p.into_inner()) = action;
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
