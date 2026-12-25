//! ts/sentlog.ts's attribution half: who sent a message — this process, the
//! agent CLI above it, the host, the working directory and its git branch —
//! attached to the post as Slack `metadata` and written to the sent log.
//!
//! The agent is found as the TypeScript finds it: the SLACK_HUB_AGENT_*
//! overrides, Claude Code's variables, else up to 12 runs of `ps -o
//! ppid=,comm= -p <pid>` up the process tree. It runs the same commands
//! (not /proc) so that both see the same tree; each gets 2 s, as there.

use crate::config::Config;
use crate::js;
use serde_json::{json, Map, Value};
use std::time::{Duration, Instant};

/// Agent CLIs recognised by process name.
const AGENT_PROCESS_NAMES: &[(&str, &str)] = &[
    ("claude", "claude-code"),
    ("codex", "codex"),
    ("gemini", "gemini"),
    ("opencode", "opencode"),
    ("cursor-agent", "cursor-agent"),
    ("aider", "aider"),
    ("amp", "amp"),
];

/// `AGENT_PROCESS_NAMES[comm]`: the agent CLI a process name stands for.
pub fn agent_cli(comm: &str) -> Option<&'static str> {
    AGENT_PROCESS_NAMES.iter().find(|(k, _)| *k == comm).map(|(_, v)| *v)
}

/// `Object.values(AGENT_PROCESS_NAMES).includes(cli)`.
pub fn is_known_cli(cli: &str) -> bool {
    AGENT_PROCESS_NAMES.iter().any(|(_, v)| *v == cli)
}

/// `path.basename(p)` (posix): the last segment, trailing slashes dropped.
pub fn basename(p: &str) -> String {
    p.trim_end_matches('/').rsplit('/').next().unwrap_or("").to_string()
}

/// Attribution: every field best-effort.
#[derive(Clone, Debug, PartialEq)]
pub struct Attribution {
    pub pid: u32,
    /// A positive integer, as `Number()` read it.
    pub agent_pid: Option<f64>,
    pub host: String,
    pub cwd: String,
    pub git_branch: Option<String>,
    pub cli: Option<String>,
    pub session_id: Option<String>,
}

/// ts/brand.ts hubEnv: `SLACK_HUB_<key>`, else `SLACK_TERM_<key>`.
pub fn hub_env<'a>(cfg: &'a Config, key: &str) -> Option<&'a str> {
    cfg.env.get(&format!("SLACK_HUB_{key}")).or_else(|| cfg.env.get(&format!("SLACK_TERM_{key}")))
}

/// attributionEnabled: unless SLACK_HUB_ATTRIBUTION is 0, off, false or no.
pub fn attribution_enabled(cfg: &Config) -> bool {
    !matches!(hub_env(cfg, "ATTRIBUTION").map(str::to_ascii_lowercase).as_deref(), Some("0" | "off" | "false" | "no"))
}

/// Runs `program args` in `cwd` with the TypeScript's PATH, as spawnSync
/// with a 2 s timeout: its exit status and stdout (`None` if it could not
/// start).
fn run(cfg: &Config, program: &str, args: &[&str], cwd: &std::path::Path) -> Option<(Option<i32>, String)> {
    use std::io::Read;
    let mut cmd = std::process::Command::new(program);
    cmd.args(args).current_dir(cwd).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null());
    // spawnSync searches the PATH of process.env, which the dotenv files may have set.
    match cfg.env.get("PATH") {
        Some(p) => cmd.env("PATH", p),
        None => cmd.env_remove("PATH"),
    };
    let mut child = cmd.spawn().ok()?;
    let mut stdout = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stdout.read_to_end(&mut buf);
        buf
    });
    let deadline = Instant::now() + Duration::from_millis(2000);
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s.code(),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(5)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    let out = reader.join().unwrap_or_default();
    Some((status, String::from_utf8_lossy(&out).into_owned()))
}

/// What `spawnSync(program, args, { encoding: "utf8", timeout })` gives:
/// `status` (`None` when a signal ended it, or it never ran), stdout and
/// stderr as text, and `error` when it could not be started or ran past its
/// time (then killed with SIGTERM, as Node does).
pub struct Spawned {
    pub status: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub error: bool,
}

/// spawnSync with the TypeScript's `process.env` (`cfg.env`: the dotenv
/// files' values and an identity's tokens included) and its working
/// directory; stdin a pipe closed at once, or /dev/null with `stdin_ignore`.
pub fn spawn_sync(cfg: &Config, program: &std::ffi::OsStr, args: &[String], timeout_ms: u64, stdin_ignore: bool) -> Spawned {
    use std::io::Read;
    use std::process::{Command, Stdio};
    let failed = || Spawned { status: None, stdout: String::new(), stderr: String::new(), error: true };
    let mut cmd = Command::new(program);
    cmd.args(args).current_dir(&cfg.cwd).env_clear().envs(cfg.child_vars()).stdout(Stdio::piped()).stderr(Stdio::piped());
    cmd.stdin(if stdin_ignore { Stdio::null() } else { Stdio::piped() });
    let Ok(mut child) = cmd.spawn() else { return failed() };
    drop(child.stdin.take());
    let drain = |pipe: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut p) = pipe {
                let _ = p.read_to_end(&mut buf);
            }
            buf
        })
    };
    let out = drain(child.stdout.take().map(|p| Box::new(p) as Box<dyn Read + Send>));
    let err = drain(child.stderr.take().map(|p| Box::new(p) as Box<dyn Read + Send>));
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    let mut timed_out = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s.code(),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(5)),
            Ok(None) if !timed_out => {
                timed_out = true;
                #[cfg(unix)]
                // SAFETY: the child is ours and not reaped yet.
                unsafe {
                    libc::kill(child.id() as i32, libc::SIGTERM);
                }
                #[cfg(not(unix))]
                let _ = child.kill();
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(5)),
            Err(_) => break None,
        }
    };
    let text = |h: std::thread::JoinHandle<Vec<u8>>| String::from_utf8_lossy(&h.join().unwrap_or_default()).into_owned();
    Spawned { status: if timed_out { None } else { status }, stdout: text(out), stderr: text(err), error: timed_out }
}

/// `spawnSync("ps", args, { encoding: "utf8", timeout: 2000 }).stdout`:
/// `None` when ps could not be started.
pub fn run_ps(cfg: &Config, args: &[&str]) -> Option<String> {
    let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
    let r = spawn_sync(cfg, std::ffi::OsStr::new("ps"), &args, 2000, false);
    (!r.error || !r.stdout.is_empty()).then_some(r.stdout)
}

/// procInfo: the parent and command name of `pid`, from `ps`.
fn proc_info(cfg: &Config, pid: u32) -> Option<(u32, String)> {
    let (_, out) = run(cfg, "ps", &["-o", "ppid=,comm=", "-p", &pid.to_string()], &cfg.cwd)?;
    let line = js::trim(&out);
    // /^(\d+)\s+(.+)$/
    let digits = line.bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 {
        return None;
    }
    let rest = &line[digits..];
    let comm = rest.trim_start_matches(js::is_space);
    if comm.len() == rest.len() || comm.is_empty() || comm.contains(['\n', '\r', '\u{2028}', '\u{2029}']) {
        return None;
    }
    let ppid: f64 = line[..digits].parse().ok()?;
    let comm = js::trim(comm);
    let base = comm.trim_end_matches('/').rsplit('/').next().unwrap_or(comm).to_string();
    Some((ppid as u32, base))
}

#[cfg(unix)]
fn parent_pid() -> u32 {
    // SAFETY: getppid cannot fail.
    unsafe { libc::getppid() as u32 }
}

#[cfg(not(unix))]
fn parent_pid() -> u32 {
    0
}

/// findAgentAncestor: the nearest of up to 12 ancestors whose name is a
/// known agent CLI.
fn find_agent_ancestor(cfg: &Config) -> Option<(u32, &'static str)> {
    let mut pid = parent_pid();
    let mut i = 0;
    while i < 12 && pid > 1 {
        let (ppid, comm) = proc_info(cfg, pid)?;
        if let Some(cli) = agent_cli(&comm) {
            return Some((pid, cli));
        }
        pid = ppid;
        i += 1;
    }
    None
}

/// positiveInt: `Number(s)` when it is a positive integer.
fn positive_int(s: Option<&str>) -> Option<f64> {
    let n = s.map_or(f64::NAN, js::string_to_number);
    (n.is_finite() && n.fract() == 0.0 && n > 0.0).then_some(n)
}

/// os.hostname().
fn hostname() -> String {
    #[cfg(unix)]
    {
        let mut buf = [0u8; 256];
        // SAFETY: the buffer is valid for its length.
        if unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) } == 0 {
            let n = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
            return String::from_utf8_lossy(&buf[..n]).into_owned();
        }
        "unknown".into()
    }
    // bun's os.hostname() on Windows: GetHostNameW into 129 characters (the
    // DNS host name, which may be longer than COMPUTERNAME, the NetBIOS
    // name, and keeps its case), Winsock started first; "unknown" if it fails.
    #[cfg(windows)]
    {
        #[link(name = "ws2_32")]
        extern "system" {
            fn WSAStartup(version: u16, data: *mut u8) -> i32;
            fn GetHostNameW(name: *mut u16, len: i32) -> i32;
        }
        let mut data = [0u8; 512];
        let mut buf = [0u16; 130];
        // SAFETY: WSADATA is under 512 bytes; 129 characters and a NUL fit.
        let ok = unsafe { WSAStartup(0x0202, data.as_mut_ptr()) == 0 && GetHostNameW(buf.as_mut_ptr(), 129) == 0 };
        if !ok {
            return "unknown".into();
        }
        let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..n])
    }
    #[cfg(not(any(unix, windows)))]
    {
        String::new()
    }
}

/// gitBranch: `git rev-parse --abbrev-ref HEAD` in `cwd`, when it succeeds.
fn git_branch(cfg: &Config) -> Option<String> {
    let (status, out) = run(cfg, "git", &["rev-parse", "--abbrev-ref", "HEAD"], &cfg.cwd)?;
    let b = if status == Some(0) { js::trim(&out).to_string() } else { String::new() };
    (!b.is_empty()).then_some(b)
}

/// captureAttribution.
pub fn capture_attribution(cfg: &Config) -> Attribution {
    let env = &cfg.env;
    let mut cli = hub_env(cfg, "AGENT_CLI").filter(|s| !s.is_empty()).map(str::to_string);
    if cli.is_none() {
        if let Some(a) = env.truthy("AI_AGENT") {
            cli = a.split('_').next().filter(|s| !s.is_empty()).map(str::to_string);
        }
    }
    if cli.is_none() && env.get("CLAUDECODE") == Some("1") {
        cli = Some("claude-code".into());
    }
    let mut agent_pid = positive_int(hub_env(cfg, "AGENT_PID")).or_else(|| positive_int(env.get("CLAUDE_PID")));
    if agent_pid.is_none() || cli.is_none() {
        if let Some((pid, name)) = find_agent_ancestor(cfg) {
            agent_pid.get_or_insert(f64::from(pid));
            cli.get_or_insert_with(|| name.to_string());
        }
    }
    let session = hub_env(cfg, "AGENT_SESSION").filter(|s| !s.is_empty()).or_else(|| env.get("CLAUDE_CODE_SESSION_ID"));
    Attribution {
        pid: std::process::id(),
        agent_pid,
        host: hostname(),
        cwd: cfg.cwd.to_string_lossy().into_owned(),
        git_branch: git_branch(cfg),
        cli,
        session_id: session.filter(|s| !s.is_empty()).map(str::to_string),
    }
}

/// `n` as a JSON number, as JavaScript writes it.
fn number(n: f64) -> Value {
    if n.fract() == 0.0 && n.abs() < 9_007_199_254_740_992.0 {
        Value::from(n as i64)
    } else {
        serde_json::Number::from_f64(n).map_or(Value::Null, Value::Number)
    }
}

/// attributionMetadata(kind, a): the `metadata` of a post (only the defined
/// fields: Slack refuses nulls).
pub fn attribution_metadata(kind: &str, a: &Attribution) -> Value {
    let mut p = Map::new();
    p.insert("kind".into(), Value::from(kind));
    p.insert("pid".into(), Value::from(a.pid));
    p.insert("host".into(), Value::from(a.host.clone()));
    p.insert("cwd".into(), Value::from(a.cwd.clone()));
    if let Some(n) = a.agent_pid {
        p.insert("agent_pid".into(), number(n));
    }
    if let Some(b) = &a.git_branch {
        p.insert("git_branch".into(), Value::from(b.clone()));
    }
    if let Some(c) = &a.cli {
        p.insert("cli".into(), Value::from(c.clone()));
    }
    if let Some(s) = &a.session_id {
        p.insert("session_id".into(), Value::from(s.clone()));
    }
    json!({ "event_type": "slack_hub_sent", "event_payload": Value::Object(p) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers() {
        assert_eq!(positive_int(Some("42")), Some(42.0));
        assert_eq!(positive_int(Some("0x10")), Some(16.0));
        assert_eq!(positive_int(Some(" 7 ")), Some(7.0));
        for bad in [None, Some(""), Some("0"), Some("-3"), Some("1.5"), Some("x")] {
            assert_eq!(positive_int(bad), None, "{bad:?}");
        }
        assert_eq!(number(4242.0), Value::from(4242));
    }
}
