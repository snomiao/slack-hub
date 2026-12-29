//! `ask --pending --push`: ts/cli.ts askPushAll and ts/askPush.ts. Each
//! answer goes to the agent that asked it (`ay send <pid> --force <msg>`, to
//! the pid in the sent log or up to three of its parents; a gone asker's to
//! the one live agent in its directory), then a decision is collected with
//! the asker's own `--waitFor` line, run as a child: this binary itself,
//! where the TypeScript runs `bun ts/cli.ts`. One pass at a time per
//! machine (`$XDG_STATE_HOME/slack-hub/ask-push.lock`). A message longer
//! than ay takes is written to a private file, and the agent is told where.

use super::pending::Item;
use super::Ctx;
use crate::attribution::{hub_env, spawn_sync};
use crate::config::Config;
use crate::profiles_write::resolve;
use crate::send::Stop;
use crate::sentlog::{mark_ask_delivered, mark_ask_pushed, pid_alive};
use crate::{js, msgfmt, settings, tz};
use crate::profiles_write::fs_message;
use serde_json::Value;
use std::ffi::OsStr;
use std::path::PathBuf;
use std::sync::OnceLock;

/// This program's file, as it was when first asked for. `--watch` asks as it
/// starts: an update replaces the file under it, and Linux then names a path
/// that is gone, where this one leads to what took its place.
pub fn own_program() -> Option<&'static PathBuf> {
    static EXE: OnceLock<Option<PathBuf>> = OnceLock::new();
    EXE.get_or_init(|| std::env::current_exe().ok()).as_ref()
}

/// PUSH_MAX: ay rejects messages over 1024 chars.
const PUSH_MAX: usize = 850;
/// PUSH_LATE_MS: an answer this much older than its push is labelled late.
const PUSH_LATE_MS: f64 = 60.0 * 60_000.0;

/// `new Date(ms).toISOString()`'s first 16 characters with `T` as a space,
/// and ` UTC`; a time past the Date range is the RangeError's message.
fn utc(ms: f64) -> Result<String, String> {
    let t = msgfmt::utc(ms).ok_or_else(|| "Invalid Date".to_string())?;
    let year = if (0..=9999).contains(&t.year) {
        format!("{:04}", t.year)
    } else {
        format!("{}{:06}", if t.year < 0 { '-' } else { '+' }, t.year.abs())
    };
    let iso = format!("{year}-{:02}-{:02}T{:02}:{:02}", t.month, t.day, t.hour, t.minute);
    let head: String = iso.chars().take(16).collect();
    Ok(format!("{} UTC", head.replacen('T', " ", 1)))
}

/// askPushTag: `[ask-answer]`, or `[ask-answer, late: …]` for an answer
/// given more than an hour before `now`.
pub fn push_tag(asked_at_ms: f64, answered_at_ms: Option<f64>, now_ms: f64) -> Result<String, String> {
    let since = answered_at_ms.unwrap_or(asked_at_ms);
    if now_ms - since < PUSH_LATE_MS {
        return Ok("[ask-answer]".into());
    }
    Ok(match answered_at_ms {
        Some(a) => format!("[ask-answer, late: answered {}]", utc(a)?),
        None => format!("[ask-answer, late: asked {}, pressed since]", utc(asked_at_ms)?),
    })
}

/// What askPushMessage is given.
pub struct PushMessage<'a> {
    pub link: &'a str,
    pub answer: &'a str,
    pub how: &'a str,
    pub question: &'a str,
    pub free_text: bool,
    pub collected: bool,
    pub gone_asker: Option<f64>,
    pub tag: &'a str,
}

/// askPushMessage: the one line the asker receives, whole (the answer as
/// given, the question's whitespace runs as one space).
pub fn push_message(p: &PushMessage) -> String {
    let head = format!("{} {} →", p.tag, p.link);
    let mut tail = if p.how.is_empty() { String::new() } else { format!(" ({})", p.how) };
    if p.free_text {
        tail += " — a free-text reply, not a choice: the question stays open";
    } else if p.collected {
        tail += " — collected ✅";
    }
    if let Some(g) = p.gone_asker.filter(|g| *g != 0.0 && !g.is_nan()) {
        tail += &format!(" — asked by pid {}, now gone: sent to this lane by its directory", js::num_to_string(g));
    }
    let q = p.question.split(js::is_space).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ");
    format!("{head} {}{tail}. Q: {q}", p.answer)
}

/// `hubEnv("AY") || "ay"`.
fn ay(cfg: &Config) -> String {
    hub_env(cfg, "AY").filter(|a| !a.is_empty()).unwrap_or("ay").to_string()
}

/// parentPid: from /proc/<pid>/stat, else `ps -o ppid=`; 0 when unknown.
pub fn parent_pid(cfg: &Config, pid: f64) -> f64 {
    let n = |s: &str| {
        let v = js::string_to_number(s);
        if v.is_nan() {
            0.0
        } else {
            v
        }
    };
    match std::fs::read(format!("/proc/{}/stat", js::num_to_string(pid))) {
        Ok(bytes) => {
            let stat: Vec<u16> = String::from_utf8_lossy(&bytes).encode_utf16().collect();
            let close = stat.iter().rposition(|&u| u == u16::from(b')')).map_or(-1, |i| i as i64);
            let from = ((close + 2).max(0) as usize).min(stat.len());
            let rest = String::from_utf16_lossy(&stat[from..]);
            rest.split(' ').nth(1).map_or(0.0, n)
        }
        Err(_) => {
            let out = crate::attribution::run_ps(cfg, &["-o", "ppid=", "-p", &js::num_to_string(pid)]).unwrap_or_default();
            n(js::trim(&out))
        }
    }
}

/// notifyAgent's state directory: `$XDG_STATE_HOME/slack-hub/ask-inbox`
/// (`~/.local/state` without it), as `path.join` writes it.
fn inbox_dir(cfg: &Config) -> String {
    let base = match cfg.env.truthy("XDG_STATE_HOME") {
        Some(b) => b.to_string(),
        None => settings::join(&cfg.homedir().to_string_lossy(), ".local/state"),
    };
    settings::join(&base, "slack-hub/ask-inbox")
}

/// `mkdirSync(path, { recursive: true, mode })` as bun makes it: the path
/// itself first, its parent only when that is missing, so the error and the
/// path it names are bun's (a file in the way is ENOTDIR for the whole path,
/// on Windows too, where the system says the path is not found).
fn mkdir_p(path: &str, mode: u32) -> Result<(), String> {
    let one = |p: &str| {
        let mut b = std::fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut b, mode);
        #[cfg(not(unix))]
        let _ = mode;
        match b.create(p) {
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && std::path::Path::new(p).is_dir() => Ok(()),
            r => r,
        }
    };
    let fail = |e: std::io::Error, p: &str| fs_message(&e, "mkdir", Some(std::path::Path::new(p)));
    match one(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let parent = crate::scope::dirname(path);
            match std::fs::metadata(&parent) {
                Ok(m) if !m.is_dir() => return Err(format!("ENOTDIR: not a directory, mkdir '{path}'")),
                Ok(_) => return Err(fail(e, path)),
                Err(_) if parent == path => return Err(fail(e, path)),
                Err(_) => {}
            }
            mkdir_p(&parent, mode)?;
            one(path).map_err(|e| fail(e, path))
        }
        r => r.map_err(|e| fail(e, path)),
    }
}

/// `mkdtempSync(prefix)`: a new directory `prefix` + six random letters and
/// digits, private (0700).
fn mkdtemp(prefix: &str) -> std::io::Result<String> {
    const CHARS: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    let mut seed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos()) ^ u128::from(std::process::id());
    for _ in 0..100 {
        let suffix: String = (0..6)
            .map(|_| {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                char::from(CHARS[((seed >> 64) % CHARS.len() as u128) as usize])
            })
            .collect();
        let dir = format!("{prefix}{suffix}");
        #[cfg_attr(not(unix), allow(unused_mut))]
        let mut b = std::fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
        match b.create(&dir) {
            Ok(()) => return Ok(dir),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::from(std::io::ErrorKind::AlreadyExists))
}

/// A file made private: `writeFileSync(path, text, { mode: 0o600 })`.
fn write_private(path: &str, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    o.open(path)?.write_all(text.as_bytes())
}

/// What notifyAgent sends: the message, or for one longer than PUSH_MAX the
/// path of a private file holding it. `Err` is the error bun's fs throws
/// for a directory or file it cannot make.
fn delivery(cfg: &Config, msg: &str) -> Result<Option<String>, String> {
    if msg.encode_utf16().count() <= PUSH_MAX {
        return Ok(Some(msg.to_string()));
    }
    let dir = inbox_dir(cfg);
    let err = |e: std::io::Error, syscall: &str, path: &str| fs_message(&e, syscall, Some(std::path::Path::new(path)));
    mkdir_p(&dir, 0o700)?;
    #[cfg(unix)]
    std::fs::set_permissions(&dir, std::os::unix::fs::PermissionsExt::from_mode(0o700)).map_err(|e| err(e, "chmod", &dir))?;
    let prefix = settings::join(&dir, "answer-");
    let answer = mkdtemp(&prefix).map_err(|e| err(e, "mkdtemp", &format!("{prefix}XXXXXX")))?;
    let file = settings::join(&answer, "message.txt");
    write_private(&file, msg).map_err(|e| err(e, "open", &file))?;
    let d = format!("[ask-answer] Full answer and question: {}", js::stringify(&Value::String(file)));
    Ok((d.encode_utf16().count() <= PUSH_MAX).then_some(d))
}

/// notifyAgent: `ay send <pid> --force <msg>` to the agent at `pid`, then up
/// to three of its parents. The pid that took it, or `None`; `Err` where
/// the TypeScript throws (the private file could not be written).
pub fn notify_agent(cfg: &Config, mut pid: f64, msg: &str) -> Result<Option<f64>, String> {
    let Some(msg) = delivery(cfg, msg)? else { return Ok(None) };
    let program = ay(cfg);
    let mut i = 0;
    while i < 4 && pid > 1.0 {
        let r = spawn_sync(cfg, OsStr::new(&program), &["send".into(), js::num_to_string(pid), "--force".into(), msg.clone()], 60_000, false);
        if r.error {
            return Ok(None); // no ay on this machine
        }
        let out = format!("{}{}", r.stdout, r.stderr);
        if !out.to_ascii_lowercase().contains("no agent matched") && (r.status == Some(0) || ["QUEUED", "sent to pid", "NOT SUBMITTED"].iter().any(|s| out.contains(s))) {
            return Ok(Some(pid));
        }
        i += 1;
        pid = parent_pid(cfg, pid);
    }
    Ok(None)
}

/// One agent `ay ls --json` lists.
pub struct Agent {
    pub pid: f64,
    pub cwd: String,
}

/// liveAgents: the agents ay knows; none when ay is missing or says
/// something else.
pub fn live_agents(cfg: &Config) -> Vec<Agent> {
    let r = spawn_sync(cfg, OsStr::new(&ay(cfg)), &["ls".into(), "--json".into()], 60_000, false);
    // JSON.parse in a try; an element that is null makes `a.pid` throw.
    let Ok(Some(Value::Array(list))) = js::json_parse(&r.stdout) else { return Vec::new() };
    if list.iter().any(Value::is_null) {
        return Vec::new();
    }
    list.iter()
        .filter_map(|a| match (a.get("pid"), a.get("cwd")) {
            (Some(Value::Number(p)), Some(Value::String(cwd))) if a.is_object() => Some(Agent {
                pid: p.as_f64().unwrap_or(f64::NAN),
                cwd: cwd.clone(),
            }),
            _ => None,
        })
        .collect()
}

/// `os.tmpdir()`: TMPDIR, TMP or TEMP, else /tmp, without a trailing slash.
fn tmpdir(cfg: &Config) -> String {
    let t = ["TMPDIR", "TMP", "TEMP"].iter().find_map(|k| cfg.env.truthy(k)).unwrap_or("/tmp");
    if t.len() > 1 && t.ends_with('/') {
        t[..t.len() - 1].to_string()
    } else {
        t.to_string()
    }
}

/// laneAgent: the live agent that took over a gone asker's lane, when it is
/// the only one in that directory (two leave the answer undelivered); none
/// for a shared directory (temp, home).
pub fn lane_agent(cfg: &Config, cwd: &str, agents: &[Agent]) -> Option<f64> {
    let home = cfg.homedir().to_string_lossy().into_owned();
    // `None` only on Windows, for a path that needs more than the working directory.
    let dir = resolve(&cfg.cwd, cwd)?;
    let tmp = resolve(&cfg.cwd, &tmpdir(cfg))?;
    if dir == resolve(&cfg.cwd, &home)? || dir == tmp || dir.starts_with(&format!("{tmp}/")) {
        return None;
    }
    // `a.cwd.replace(/^~(?=\/|$)/, homedir())`.
    let expand = |p: &str| match p.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => format!("{}{rest}", js::substitution(&home, p, 0, "~")),
        _ => p.to_string(),
    };
    let here: Vec<&Agent> = agents.iter().filter(|a| resolve(&cfg.cwd, &expand(&a.cwd)).as_ref() == Some(&dir) && pid_alive(a.pid)).collect();
    match here[..] {
        [one] => Some(one.pid),
        _ => None,
    }
}

/// The push lock's path, its directory made (`mkdirSync(…, { recursive:
/// true })`); a directory that cannot be made is the error bun's fs throws.
pub fn prepare_lock(cfg: &Config) -> Result<String, Stop> {
    let home = cfg.homedir().to_string_lossy().into_owned();
    let base = match cfg.env.truthy("XDG_STATE_HOME") {
        Some(b) => b.to_string(),
        None => settings::join(&home, ".local/state"),
    };
    let named = settings::join(&base, "slack-hub");
    let legacy = settings::join(&base, "slack-term");
    let dir = if !std::path::Path::new(&named).exists() && std::path::Path::new(&legacy).exists() { legacy } else { named };
    let path = settings::join(&dir, "ask-push.lock");
    let dir = crate::scope::dirname(&path);
    mkdir_p(&dir, 0o777).map_err(Stop::Error)?;
    Ok(path)
}

/// acquirePushLock: the lock taken (a dead holder's taken over), or `false`
/// when a live pass holds it.
fn acquire_lock(path: &str) -> bool {
    use std::io::Write;
    for _ in 0..2 {
        match std::fs::OpenOptions::new().write(true).create_new(true).open(path) {
            Ok(mut f) => {
                let _ = f.write_all(std::process::id().to_string().as_bytes());
                return true;
            }
            Err(_) => {
                let holder = std::fs::read(path).map_or(0.0, |b| js::string_to_number(js::trim(&String::from_utf8_lossy(&b))));
                if holder != 0.0 && !holder.is_nan() && holder != f64::from(std::process::id()) && pid_alive(holder) {
                    return false;
                }
                let _ = std::fs::remove_file(path);
            }
        }
    }
    false
}

/// askPushAll: tell each alive asker its answer over ay, then collect a
/// decision with its own `--waitFor` line; a free-text reply is marked
/// delivered instead. `Err` is what the TypeScript would throw (a time past
/// the Date range in a late tag).
pub fn push_all(c: &Ctx, lock: &str, items: &mut [Item], self_args: &[String], problems: &mut Vec<String>) -> Result<(), String> {
    let cfg = c.cfg;
    if !acquire_lock(lock) {
        problems.push("another `ask --pending --push` pass is running: nothing pushed by this one".into());
        return Ok(());
    }
    let r = push_each(cfg, items, self_args, problems);
    let _ = std::fs::remove_file(lock);
    r
}

fn push_each(cfg: &Config, items: &mut [Item], self_args: &[String], problems: &mut Vec<String>) -> Result<(), String> {
    let me = hub_env(cfg, "IDENTITY").map(str::to_string);
    let mut agents: Option<Vec<Agent>> = None;
    for it in items.iter_mut() {
        let r = &it.row;
        let already = r.pushed_answer.as_deref() == Some(it.answer.as_str());
        let mut pid = r.asker();
        // A decision already pushed whose collect failed last pass is only
        // collected now.
        if !already {
            let asker = pid;
            let target = if it.alive { Some(asker) } else { lane_agent(cfg, &r.cwd, agents.get_or_insert_with(|| live_agents(cfg))) };
            let Some(target) = target else {
                it.undelivered = Some(format!("the asker (pid {}) is gone and no live agent runs in {}", js::num_to_string(asker), r.cwd));
                continue;
            };
            let answered = it.answered_ts.as_deref().filter(|t| !t.is_empty()).map(|t| js::string_to_number(t) * 1000.0);
            let tag = push_tag(r.sent_at, answered, tz::now_ms())?;
            let msg = push_message(&PushMessage {
                link: &it.link,
                answer: &it.answer,
                how: &it.how,
                question: &it.question,
                free_text: it.free_text,
                collected: !it.free_text,
                gone_asker: (!it.alive).then_some(asker),
                tag: &tag,
            });
            // A file that could not be written ends the pass with fs's error.
            let Some(took) = notify_agent(cfg, target, &msg)? else {
                let why = format!("pid {} did not take the push over ay — tried again next pass", js::num_to_string(target));
                problems.push(format!("{}: {why}", it.link));
                it.undelivered = Some(why);
                continue;
            };
            pid = took;
            mark_ask_pushed(cfg, &r.channel, &r.ts, &it.answer);
        } else if it.free_text {
            continue;
        }
        let mut collected = false;
        if it.free_text {
            mark_ask_delivered(cfg, &r.channel, &r.ts, &it.answer, it.cursor.as_deref().unwrap_or(""));
        } else {
            let mut args: Vec<String> = Vec::new();
            if let Some(who) = r.identity.as_deref().filter(|w| !w.is_empty() && Some(*w) != me.as_deref()) {
                args.push(format!("@{who}"));
            }
            args.extend(self_args.iter().cloned());
            args.extend(["ask".into(), format!("--waitFor={}", it.link), "--timeout".into(), "0".into()]);
            if r.as_bot != 0.0 && !r.as_bot.is_nan() {
                args.push("--as-bot".into());
            }
            if let Some(after) = r.delivered_cursor.as_deref().filter(|a| !a.is_empty()) {
                args.push(format!("--after={after}"));
            }
            let status = match own_program() {
                Some(exe) => spawn_sync(cfg, exe.as_os_str(), &args, 120_000, true).status,
                None => None,
            };
            collected = status == Some(0);
            if !collected {
                let how = status.map_or_else(|| "on a signal".to_string(), |s| s.to_string());
                problems.push(format!("{}: pushed, but collecting it exited {how} — collect by hand: {}", it.link, it.collect));
            }
        }
        it.pushed = Some((pid, collected));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_and_messages() {
        let now = 1_800_000_000_000.0;
        assert_eq!(push_tag(now - 1000.0, None, now).unwrap(), "[ask-answer]");
        assert_eq!(push_tag(now - 2.0 * PUSH_LATE_MS, None, now).unwrap(), "[ask-answer, late: asked 2027-01-15 06:00 UTC, pressed since]");
        assert_eq!(push_tag(0.0, Some(now - 2.0 * PUSH_LATE_MS), now).unwrap(), "[ask-answer, late: answered 2027-01-15 06:00 UTC]");
        assert_eq!(push_tag(f64::NAN, None, now), Err("Invalid Date".into()));
        // The answer as given; the question's whitespace runs as one space.
        let m = push_message(&PushMessage { link: "L", answer: "yes\n  please", how: "1️⃣", question: "Ship  it?", free_text: false, collected: true, gone_asker: None, tag: "[ask-answer]" });
        assert_eq!(m, "[ask-answer] L → yes\n  please (1️⃣) — collected ✅. Q: Ship it?");
        // Nothing is cut: a long one goes to a file (notify_agent).
        let long = "x".repeat(2000);
        let m = push_message(&PushMessage { link: "L", answer: &long, how: "", question: &long, free_text: true, collected: false, gone_asker: Some(42.0), tag: "[t]" });
        assert_eq!(m.encode_utf16().count(), 4000 + "[t] L → ".encode_utf16().count() + " — a free-text reply, not a choice: the question stays open — asked by pid 42, now gone: sent to this lane by its directory. Q: ".encode_utf16().count());
    }
}
