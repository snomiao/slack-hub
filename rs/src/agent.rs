//! `slack agent status` and `slack agent run` (ts/agent.ts): a bot's agent
//! session on a thread (agents.sessions.setStatus / rename, JSON POSTs with a
//! 10 s limit), and a command kept "processing" by a heartbeat while it runs.
//!
//! `agent run` owns the command's lifetime as runAgent does: SIGINT and
//! SIGTERM are passed on to the command (SIGKILL follows 5 s later), the
//! last heartbeat is waited for before the final status, and the exit code is
//! the command's, 128 + the signal's number, or 127 when it cannot start.
//! On Windows (no such signals) it is the JavaScript's.

use crate::api::{self, Api};
use crate::middleware::Ready;
use crate::yargs::Argv;
use crate::{cli, js, out, resolve, target};
use serde_json::{json, Value};

const STATUS: &str = "agents.sessions.setStatus";
const RENAME: &str = "agents.sessions.rename";
/// agentPost's `AbortSignal.timeout(10_000)`.
const LIMIT_MS: u64 = 10_000;

/// What ends the handler: a thrown error (its message, exit 1), or the
/// JavaScript's turn.
enum Stop {
    HandBack,
    Error(String),
}

impl From<api::Fail> for Stop {
    fn from(f: api::Fail) -> Stop {
        match f {
            api::Fail::HandBack => Stop::HandBack,
            e => Stop::Error(e.message()),
        }
    }
}

fn finish(r: Result<i32, Stop>) -> ! {
    match r {
        Ok(code) => out::exit(code),
        Err(Stop::HandBack) => out::hand_back(),
        Err(Stop::Error(m)) => cli::fail(&m),
    }
}

/// ts/agent.ts validateTitle.
fn validate_title(title: Option<&str>) -> Result<(), Stop> {
    if let Some(t) = title {
        if js::trim(t).is_empty() || t.chars().count() > 200 {
            return Err(Stop::Error("--title must contain 1–200 characters.".into()));
        }
    }
    Ok(())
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
    let r = match target::parse_target_thread(&ready.cfg, t, true) {
        Err(_) => return Err(Stop::HandBack),
        Ok(Err(e)) => return Err(Stop::Error(e)),
        Ok(Ok(r)) => r,
    };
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
    out::commit_write(STATUS);
    api.post_within(token, STATUS, &with(thread, "status", status), LIMIT_MS)
}

fn rename(api: &Api, token: &str, thread: &Value, title: &str) -> Result<Value, api::Fail> {
    out::commit_write(RENAME);
    api.post_within(token, RENAME, &with(thread, "title", title), LIMIT_MS)
}

/// The options both subcommands take: `--title` and `--bot-token-env`
/// (`None`: given twice, which only the JavaScript answers).
fn common(argv: &Argv) -> Option<(Option<String>, Option<String>)> {
    Some((cli::opt_str(argv, "title")?, cli::opt_str(argv, "bot-token-env")?))
}

/// `slack agent status <target> <status>`.
pub fn status(ready: &Ready, argv: &Argv) -> ! {
    let Some((title, env_name)) = common(argv) else { out::hand_back() };
    let (Some(t), Some(status)) = (argv.str("target"), argv.str("status")) else { out::hand_back() };
    let Ok(api) = Api::new(&ready.cfg) else { out::hand_back() };
    finish((|| {
        validate_title(title.as_deref())?;
        let token = bot_token(ready, env_name.as_deref())?;
        let thread = thread_target(ready, &api, &token, t)?;
        set_status(&api, &token, &thread, status)?;
        if let Some(title) = &title {
            rename(&api, &token, &thread, title)?;
        }
        Ok(0)
    })())
}

/// The command after the first `--` of the command line, as
/// `process.argv.slice(process.argv.indexOf("--") + 1)` takes it.
fn command_line() -> Option<Vec<String>> {
    let args = std::env::args_os().skip(1).map(|a| a.into_string()).collect::<Result<Vec<String>, _>>().ok()?;
    // bun drops a `--` right after the script: process.argv never has it.
    let args = if args.first().is_some_and(|a| a == "--") { &args[1..] } else { &args[..] };
    Some(args.iter().position(|a| a == "--").map_or_else(Vec::new, |i| args[i + 1..].to_vec()))
}

/// `slack agent run <target> -- <command…>`.
pub fn run(ready: &Ready, argv: &Argv) -> ! {
    if cfg!(not(unix)) {
        out::hand_back()
    }
    let Some((title, env_name)) = common(argv) else { out::hand_back() };
    let Some(t) = argv.str("target") else { out::hand_back() };
    let Some(every) = argv.get("every").and_then(Value::as_f64) else { out::hand_back() };
    let close = cli::flag(argv, "close");
    let Some(command) = command_line() else { out::hand_back() };
    let Ok(api) = Api::new(&ready.cfg) else { out::hand_back() };
    finish((|| {
        validate_title(title.as_deref())?;
        if !every.is_finite() || every <= 0.0 || every >= 3600.0 {
            return Err(Stop::Error("--every must be greater than 0 and less than 3600 seconds.".into()));
        }
        if command.first().is_none_or(String::is_empty) {
            return Err(Stop::Error("agent run requires -- <command...>".into()));
        }
        let token = bot_token(ready, env_name.as_deref())?;
        let thread = thread_target(ready, &api, &token, t)?;
        Ok(run_agent(&api, &token, &thread, &command, every, title.as_deref(), close))
    })())
}

/// `console.error(`agent: ${context}: …`)`: an Error's message, else
/// "request failed".
fn report(context: &str, e: &api::Fail) {
    match e {
        api::Fail::HandBack => out::err(&format!("agent: {context}: {}", out::write_failed(STATUS))),
        e => out::err(&format!("agent: {context}: {}", e.message())),
    }
}

#[cfg(unix)]
mod child {
    //! The command, spawned as `spawn(cmd, args, { stdio: "inherit" })`
    //! spawns it, watched from a thread that rings the bell when it ends.
    use crate::realtime;
    use std::os::unix::process::ExitStatusExt;
    use std::sync::{Arc, Mutex};

    pub struct Child {
        pub pid: i32,
        /// The exit code as runAgent works it out: the code, or 128 + the
        /// signal's number; `None` while it runs.
        pub done: Arc<Mutex<Option<i32>>>,
    }

    pub fn spawn(cmd: &[String]) -> Option<Child> {
        let mut c = std::process::Command::new(&cmd[0]).args(&cmd[1..]).spawn().ok()?;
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
        Some(Child { pid, done })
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
    }
}

/// The running command's pid (0: none), for `forward`.
#[cfg(unix)]
static CHILD: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);

/// runAgent's `stop`, on the signal: the first one only, passed on to the
/// command while it runs (a repeated interrupt must not bypass the final
/// write). The main thread follows up with SIGKILL 5 s later.
#[cfg(unix)]
fn forward(sig: i32) {
    if crate::realtime::stopped() != Some(sig) {
        return;
    }
    let pid = CHILD.swap(0, std::sync::atomic::Ordering::SeqCst);
    if pid > 0 {
        // SAFETY: kill(2) on the child's pid, not reaped yet (CHILD is cleared first).
        unsafe { libc::kill(pid, sig) };
    }
}

/// ts/agent.ts runAgent.
#[cfg(unix)]
fn run_agent(api: &Api, token: &str, thread: &Value, command: &[String], every: f64, title: Option<&str>, close: bool) -> i32 {
    use crate::realtime::{self, now_ms};
    use std::sync::atomic::Ordering;
    let sigs = [libc::SIGINT, libc::SIGTERM];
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
        Ok(()) if realtime::stopped().is_none() => match child::spawn(command) {
            None => {
                out::err("agent: could not start command");
                code = 127;
            }
            Some(c) => {
                CHILD.store(c.pid, Ordering::SeqCst);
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
                        c.kill(libc::SIGKILL);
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
                CHILD.store(0, Ordering::SeqCst);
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

#[cfg(not(unix))]
fn run_agent(_: &Api, _: &str, _: &Value, _: &[String], _: f64, _: Option<&str>, _: bool) -> i32 {
    out::hand_back()
}
