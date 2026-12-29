//! `slack agent status` and `slack agent run` (ts/agent.ts): a bot's agent
//! session on a thread (agents.sessions.setStatus / rename, JSON POSTs with a
//! 10 s limit), and a command kept "processing" by a heartbeat while it runs.
//!
//! `agent run` owns the command's lifetime as runAgent does: SIGINT and
//! SIGTERM are passed on to the command (SIGKILL follows 5 s later), the
//! last heartbeat is waited for before the final status, and the exit code is
//! the command's, 128 + the signal's number, or 127 when it cannot start.
//! On Windows, Ctrl+C (or Ctrl+Break) is the SIGINT and the console closing
//! the SIGTERM (rs/src/realtime.rs), and passing a signal on terminates the
//! command, as libuv's `child.kill` does there.

use crate::api::{self, Api};
use crate::middleware::Ready;
use crate::yargs::Argv;
use crate::{cli, js, out, resolve, target};
use serde_json::{json, Value};

const STATUS: &str = "agents.sessions.setStatus";
const RENAME: &str = "agents.sessions.rename";
/// agentPost's `AbortSignal.timeout(10_000)`.
const LIMIT_MS: u64 = 10_000;
/// `ENOEXEC`: a file that may be run but is no program (a script without `#!`).
const ENOEXEC: i32 = 8;

/// What ends the handler: a thrown error (its message, exit 1).
enum Stop {
    Error(String),
}

impl From<api::Fail> for Stop {
    fn from(f: api::Fail) -> Stop {
        Stop::Error(f.message())
    }
}

fn finish(r: Result<i32, Stop>) -> ! {
    match r {
        Ok(code) => out::exit(code),
        Err(Stop::Error(m)) => cli::fail(&m),
    }
}

/// ts/agent.ts validateTitle: the title, when there is one. Given twice it
/// is an array, which has no `trim`.
fn validate_title(title: Option<&Value>) -> Result<Option<String>, Stop> {
    match title {
        None => Ok(None),
        Some(Value::String(t)) => {
            if js::trim(t).is_empty() || t.chars().count() > 200 {
                return Err(Stop::Error("--title must contain 1–200 characters.".into()));
            }
            Ok(Some(t.clone()))
        }
        Some(_) => Err(Stop::Error("title.trim is not a function. (In 'title.trim()', 'title.trim' is undefined)".into())),
    }
}

/// ts/agent.ts botToken.
fn bot_token(ready: &Ready, env_name: Option<&str>) -> Result<String, Stop> {
    if let Some(name) = env_name {
        let ok = name.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_') && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if !ok {
            return Err(Stop::Error("--bot-token-env must name an environment variable, not contain a token.".into()));
        }
    }
    let token = match env_name {
        None => ready.cfg.env.get("SLACK_BOT_TOKEN").filter(|t| t.starts_with("xoxb-")),
        Some(name) => ready.cfg.env.get(name),
    };
    match token {
        Some(t) if t.starts_with("xoxb-") => Ok(t.to_string()),
        _ => Err(Stop::Error("Agent commands require a bot token (xoxb). Set SLACK_BOT_TOKEN or --bot-token-env NAME; user tokens are refused.".into())),
    }
}

/// ts/agent.ts threadTarget: `{ channel_id, thread_ts }`.
fn thread_target(ready: &Ready, api: &Api, token: &str, t: &str) -> Result<Value, Stop> {
    let r = target::parse_target_thread(&ready.cfg, t, true).map_err(Stop::Error)?;
    let Some(ts) = r.ts.filter(|ts| target::is_slack_ts(ts)) else {
        return Err(Stop::Error("Target must include a thread root: C00000001:1700000000.000100, #channel:ts, or a message permalink.".into()));
    };
    let channel = resolve::resolve_channel(api, token, &r.r#ref, None)?;
    Ok(json!({ "channel_id": channel, "thread_ts": ts }))
}

/// `{ ...thread, <key>: value }`.
fn with(thread: &Value, key: &str, value: &str) -> Value {
    let mut b = thread.clone();
    if let Value::Object(o) = &mut b {
        o.insert(key.into(), Value::String(value.into()));
    }
    b
}

fn set_status(api: &Api, token: &str, thread: &Value, status: &str) -> Result<Value, api::Fail> {
    api.post_within(token, STATUS, &with(thread, "status", status), LIMIT_MS)
}

fn rename(api: &Api, token: &str, thread: &Value, title: &str) -> Result<Value, api::Fail> {
    api.post_within(token, RENAME, &with(thread, "title", title), LIMIT_MS)
}

/// The options both subcommands take: `--title` as given (an array when
/// given twice) and `--bot-token-env` as its RegExp test reads it (`a,b`).
fn common(argv: &Argv) -> (Option<Value>, Option<String>) {
    let given = |k: &str| argv.get(k).filter(|v| !v.is_null()).cloned();
    (given("title"), given("bot-token-env").map(|v| js::to_string(Some(&v))))
}

/// A positional as the handler passes it on.
fn positional(argv: &Argv, key: &str) -> String {
    js::to_string(argv.get(key))
}

/// `slack agent status <target> <status>`.
pub fn status(ready: &Ready, argv: &Argv) -> ! {
    let (title, env_name) = common(argv);
    let (t, status) = (positional(argv, "target"), positional(argv, "status"));
    let api = Api::open(&ready.cfg);
    finish((|| {
        let title = validate_title(title.as_ref())?;
        let token = bot_token(ready, env_name.as_deref())?;
        let thread = thread_target(ready, &api, &token, &t)?;
        set_status(&api, &token, &thread, &status)?;
        if let Some(title) = &title {
            rename(&api, &token, &thread, title)?;
        }
        Ok(0)
    })())
}

/// The command after the first `--` of the command line, as
/// `process.argv.slice(process.argv.indexOf("--") + 1)` takes it.
/// An argument that is not UTF-8 reaches it with U+FFFD, as bun decodes it.
fn command_line() -> Vec<String> {
    let args: Vec<String> = std::env::args_os().skip(1).map(|a| a.to_string_lossy().into_owned()).collect();
    // bun drops a `--` right after the script: process.argv never has it.
    let args = if args.first().is_some_and(|a| a == "--") { &args[1..] } else { &args[..] };
    args.iter().position(|a| a == "--").map_or_else(Vec::new, |i| args[i + 1..].to_vec())
}

/// `slack agent run <target> -- <command…>`.
pub fn run(ready: &Ready, argv: &Argv) -> ! {
    let (title, env_name) = common(argv);
    let t = positional(argv, "target");
    // `Number(argv.every)`: NaN for an array (the option given twice).
    let every = js::to_number(argv.get("every"));
    let close = cli::flag(argv, "close");
    let command = command_line();
    let api = Api::open(&ready.cfg);
    finish((|| {
        let title = validate_title(title.as_ref())?;
        if !every.is_finite() || every <= 0.0 || every >= 3600.0 {
            return Err(Stop::Error("--every must be greater than 0 and less than 3600 seconds.".into()));
        }
        if command.first().is_none_or(String::is_empty) {
            return Err(Stop::Error("agent run requires -- <command...>".into()));
        }
        let token = bot_token(ready, env_name.as_deref())?;
        let thread = thread_target(ready, &api, &token, &t)?;
        Ok(run_agent(&api, &token, &thread, &command, every, title.as_deref(), close))
    })())
}

/// `console.error(`agent: ${context}: …`)`: an Error's message, else
/// "request failed".
fn report(context: &str, e: &api::Fail) {
    out::err(&format!("agent: {context}: {}", e.message()))
}

#[cfg(unix)]
mod child {
    //! The command, spawned as `spawn(cmd, args, { stdio: "inherit" })`
    //! spawns it, watched from a thread that rings the bell when it ends.
    use crate::config::Config;
    use crate::realtime;
    use std::os::unix::process::ExitStatusExt;
    use std::sync::atomic::{AtomicI32, Ordering};
    use std::sync::{Arc, Mutex};

    pub const SIGKILL: i32 = libc::SIGKILL;

    pub struct Child {
        pid: i32,
        /// The exit code as runAgent works it out: the code, or 128 + the
        /// signal's number; `None` while it runs.
        done: Arc<Mutex<Option<i32>>>,
    }

    /// The running command's pid (0: none), for `pass_on`.
    static RUNNING: AtomicI32 = AtomicI32::new(0);

    pub fn spawn(cfg: &Config, cmd: &[String]) -> std::io::Result<Child> {
        // `process.env`: the .env files' values and the identity's token,
        // not what this process was started with. A bare name is looked up
        // in that PATH, as std does for an environment given.
        let mut c = std::process::Command::new(&cmd[0]).args(&cmd[1..]).env_clear().envs(cfg.child_vars()).spawn()?;
        let pid = c.id() as i32;
        let done = Arc::new(Mutex::new(None));
        let d = done.clone();
        std::thread::spawn(move || {
            let code = match c.wait() {
                Ok(s) => s.code().or_else(|| s.signal().map(|n| 128 + n)).unwrap_or(1),
                Err(_) => 1,
            };
            *d.lock().unwrap_or_else(|p| p.into_inner()) = Some(code);
            realtime::ring();
        });
        Ok(Child { pid, done })
    }

    impl Child {
        pub fn exited(&self) -> Option<i32> {
            *self.done.lock().unwrap_or_else(|p| p.into_inner())
        }

        /// `child.kill(sig)`.
        pub fn kill(&self, sig: i32) {
            // SAFETY: kill(2) on the child's pid, which is not reaped before `exited`.
            unsafe { libc::kill(self.pid, sig) };
        }

        /// Makes it the command `pass_on` passes a signal on to.
        pub fn adopt(&self) {
            RUNNING.store(self.pid, Ordering::SeqCst);
        }
    }

    /// No command to pass a signal on to any more.
    pub fn disown() {
        RUNNING.store(0, Ordering::SeqCst);
    }

    /// `child.kill(sig)` on the adopted command, once.
    pub fn pass_on(sig: i32) {
        let pid = RUNNING.swap(0, Ordering::SeqCst);
        if pid > 0 {
            // SAFETY: kill(2) on the child's pid, not reaped yet (RUNNING is cleared first).
            unsafe { libc::kill(pid, sig) };
        }
    }
}

#[cfg(windows)]
mod child {
    //! The command, spawned as `spawn(cmd, args, { stdio: "inherit" })`
    //! spawns it, watched from a thread that rings the bell when it ends.
    //! Windows has no signals to send it: `child.kill(sig)` is libuv's
    //! TerminateProcess (exit code 1) for any of them, and so is `kill`.
    use crate::config::Config;
    use crate::realtime::{self, win32};
    use std::os::windows::io::AsRawHandle;
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex, MutexGuard};

    pub const SIGKILL: i32 = 9;

    /// The process, shared: its handle stays open while any clone lives.
    type Proc = Arc<Mutex<std::process::Child>>;

    pub struct Child {
        proc: Proc,
        /// The exit code; `None` while it runs.
        done: Arc<Mutex<Option<i32>>>,
    }

    /// The running command, for `pass_on`.
    static RUNNING: Mutex<Option<Proc>> = Mutex::new(None);

    fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
        m.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Bun's `which` on Windows, which its `spawn` runs the command through:
    /// a name not ending in .exe, .cmd or .bat is tried with each of them, a
    /// path from the current directory (then like a name), a name in each
    /// PATH directory. `None`: std's own search (.exe only) is left.
    fn which(bin: &str) -> Option<PathBuf> {
        const EXTS: [&str; 3] = ["exe", "cmd", "bat"];
        let has_ext = bin.len() >= 4 && bin.is_char_boundary(bin.len() - 4) && EXTS.iter().any(|e| bin[bin.len() - 4..].eq_ignore_ascii_case(&format!(".{e}")));
        let find = |base: PathBuf| -> Option<PathBuf> {
            if has_ext {
                return base.is_file().then_some(base);
            }
            EXTS.iter()
                .map(|e| {
                    let mut p = base.clone().into_os_string();
                    p.push(format!(".{e}"));
                    PathBuf::from(p)
                })
                .find(|p| p.is_file())
        };
        if Path::new(bin).is_absolute() {
            return find(PathBuf::from(bin));
        }
        if bin.contains(['/', '\\']) {
            if let Some(p) = std::env::current_dir().ok().and_then(|d| find(d.join(bin))) {
                return Some(p);
            }
        }
        let path = std::env::var_os("PATH")?;
        path.to_str()?.split(';').filter(|d| !d.is_empty()).find_map(|d| find(Path::new(d).join(bin)))
    }

    pub fn spawn(cfg: &Config, cmd: &[String]) -> std::io::Result<Child> {
        // std runs a .cmd or .bat through cmd.exe, its arguments escaped (or refused).
        let program = which(&cmd[0]).map_or_else(|| cmd[0].clone().into(), PathBuf::into_os_string);
        let c = std::process::Command::new(program).args(&cmd[1..]).env_clear().envs(cfg.child_vars()).spawn()?;
        let handle = c.as_raw_handle() as usize;
        let proc: Proc = Arc::new(Mutex::new(c));
        let done = Arc::new(Mutex::new(None));
        let (p, d) = (proc.clone(), done.clone());
        std::thread::spawn(move || {
            // Waited on without the lock, which `kill` takes meanwhile.
            let code = loop {
                // SAFETY: the handle stays open while `p` lives.
                unsafe { win32::WaitForSingleObject(handle as win32::Handle, win32::INFINITE) };
                match lock(&p).try_wait() {
                    Ok(Some(s)) => break s.code().unwrap_or(1),
                    // A wait that failed: poll instead.
                    Ok(None) => std::thread::sleep(std::time::Duration::from_millis(50)),
                    Err(_) => break 1,
                }
            };
            *lock(&d) = Some(code);
            realtime::ring();
        });
        Ok(Child { proc, done })
    }

    impl Child {
        pub fn exited(&self) -> Option<i32> {
            *lock(&self.done)
        }

        /// `child.kill(sig)`: TerminateProcess, whatever the signal.
        pub fn kill(&self, _sig: i32) {
            let _ = lock(&self.proc).kill();
        }

        /// Makes it the command `pass_on` passes a signal on to.
        pub fn adopt(&self) {
            *lock(&RUNNING) = Some(self.proc.clone());
        }
    }

    /// No command to pass a signal on to any more.
    pub fn disown() {
        *lock(&RUNNING) = None;
    }

    /// `child.kill(sig)` on the adopted command, once.
    pub fn pass_on(_sig: i32) {
        let running = lock(&RUNNING).take();
        if let Some(p) = running {
            let _ = lock(&p).kill();
        }
    }
}

/// runAgent's `stop`, on the signal: the first one only, passed on to the
/// command while it runs (a repeated interrupt must not bypass the final
/// write). The main thread follows up with SIGKILL 5 s later.
fn forward(sig: i32) {
    if crate::realtime::stopped() != Some(sig) {
        return;
    }
    child::pass_on(sig);
}

/// ts/agent.ts runAgent.
fn run_agent(api: &Api, token: &str, thread: &Value, command: &[String], every: f64, title: Option<&str>, close: bool) -> i32 {
    use crate::realtime::{self, now_ms};
    let sigs = [realtime::SIGINT, realtime::SIGTERM];
    realtime::catch(&sigs, Some(forward));
    let mut code = 1;
    // attempted: even a lost response may have set processing remotely.
    let started = (|| -> Result<(), api::Fail> {
        set_status(api, token, thread, "processing")?;
        if realtime::stopped().is_none() {
            if let Some(t) = title {
                rename(api, token, thread, t)?;
            }
        }
        Ok(())
    })();
    match started {
        Err(e) => report("could not start agent session", &e),
        Ok(()) if realtime::stopped().is_none() => match child::spawn(api.cfg(), command) {
            // `spawn` throws there and then, before there is a child.
            Err(e) if e.raw_os_error() == Some(ENOEXEC) => {
                out::err(&format!("agent: could not start agent session: ENOEXEC: unknown error, posix_spawn '{}'", command[0]));
            }
            Err(_) => {
                out::err("agent: could not start command");
                code = 127;
            }
            Ok(c) => {
                c.adopt();
                // A signal that came while it started found no child to pass it to.
                if let Some(sig) = realtime::stopped() {
                    forward(sig);
                }
                let period = realtime::timer_ms(every * 1000.0);
                let mut next_beat = now_ms() + period;
                let mut kill_at: Option<f64> = None;
                loop {
                    let seen = realtime::rings();
                    if let Some(c) = c.exited() {
                        code = c;
                        break;
                    }
                    if realtime::stopped().is_some() && kill_at.is_none() {
                        // `stop` passed the signal on (`forward`); SIGKILL follows.
                        kill_at = Some(now_ms() + 5000.0);
                    }
                    if kill_at.is_some_and(|k| now_ms() >= k) {
                        kill_at = Some(f64::INFINITY);
                        c.kill(child::SIGKILL);
                    }
                    if now_ms() >= next_beat {
                        if realtime::stopped().is_none() {
                            if let Err(e) = set_status(api, token, thread, "processing") {
                                report("heartbeat failed; retrying on next tick", &e);
                            }
                        }
                        // The ticks that came while it was in flight are skipped (`refreshing`).
                        while next_beat <= now_ms() {
                            next_beat += period;
                        }
                        continue;
                    }
                    realtime::wait_until(seen, kill_at.map_or(next_beat, |k| k.min(next_beat)));
                }
                child::disown();
            }
        },
        Ok(()) => {}
    }
    if let Err(e) = set_status(api, token, thread, if close { "closed" } else { "active" }) {
        report("final status clear failed", &e);
        if code == 0 {
            code = 1;
        }
    }
    realtime::release(&sigs);
    realtime::stopped().map_or(code, |sig| 128 + sig)
}
