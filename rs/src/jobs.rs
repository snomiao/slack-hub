//! `--async` on any command, `slack jobs [jobId]`, and the hidden
//! `_post-worker <jobFile>` that runs a queued command: ts/cli.ts main()'s
//! queue (with ts/asyncArgs.ts) and the two command handlers.
//!
//! `slack … --async` writes the command to
//! `~/.local/state/slack-post/jobs/<id>.json` and starts the worker
//! detached, then exits; the worker runs the command as a child, records how
//! it ended (and `last-failed.json` when it failed), and runs the
//! `--async-callback`. Where the TypeScript starts `bun ts/cli.ts` (its own
//! runtime and script) for the worker and the command, this binary starts
//! itself, with the environment the TypeScript's children inherit (the
//! dotenv files and `@who` applied).
//!
//! A job file of a shape slack-hub never writes,
//! which the JavaScript would trip over with a TypeError of its runtime's
//! wording, is a plain error (`not_a_job`); JSON only JavaScript reads
//! (numbers past a double, lone surrogates) is taken as no JSON.

use crate::config::Config;
use crate::middleware::Ready;
use crate::yargs::Argv;
use crate::{cli, gate, js, out, scope, settings};
use serde_json::{json, Map, Value};
use std::io::{IsTerminal, Read, Write};

/// ts/asyncArgs.ts asyncCommandArgs: the queue's options taken out (the
/// end-of-options `--` and what follows it kept as they are).
pub struct Queued {
    pub enabled: bool,
    pub args: Vec<String>,
    pub callback: Option<String>,
}

/// asyncCommandArgs; `Err` is the message it throws.
pub fn async_command_args(args: &[String]) -> Result<Queued, String> {
    let mut forwarded = Vec::new();
    let (mut enabled, mut help, mut callback) = (false, false, None);
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        if arg == "--" {
            forwarded.extend_from_slice(&args[i..]);
            break;
        }
        if arg == "--async-callback" {
            if i + 1 == args.len() || args[i + 1] == "--" {
                return Err("--async-callback needs a command".into());
            }
            i += 1;
            callback = Some(args[i].clone());
        } else if let Some(c) = arg.strip_prefix("--async-callback=") {
            callback = Some(c.to_string());
        } else if arg == "--async" {
            enabled = true;
        } else {
            if arg == "--help" || arg == "-h" {
                help = true;
            }
            forwarded.push(arg.clone());
        }
        i += 1;
    }
    Ok(Queued { enabled: enabled && !help, args: forwarded, callback })
}

/// `path.join(os.homedir(), ".local", "state", "slack-post")`.
fn state_dir(cfg: &Config) -> String {
    settings::join(&cfg.homedir().to_string_lossy(), ".local/state/slack-post")
}

/// `n.toString(36)` for a whole number.
fn base36(mut n: u64) -> String {
    const DIGITS: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let mut out = Vec::new();
    loop {
        out.push(DIGITS[(n % 36) as usize]);
        n /= 36;
        if n == 0 {
            break;
        }
    }
    out.reverse();
    String::from_utf8(out).unwrap_or_default()
}

/// `${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 6)}`.
fn job_id() -> String {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let mut seed = nanos ^ (u128::from(std::process::id()) << 64);
    let random: String = (0..4)
        .map(|_| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            char::from(b"0123456789abcdefghijklmnopqrstuvwxyz"[((seed >> 64) % 36) as usize])
        })
        .collect();
    format!("{}-{random}", base36(scope::now_ms()))
}

/// `fs.mkdirSync(dir, { recursive: true, mode: 0o700 })`.
fn make_private_dirs(dir: &str) -> std::io::Result<()> {
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
    b.create(dir)
}

/// `fs.chmodSync(path, mode)`.
fn chmod(path: &str, mode: u32) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        std::fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(mode))
    }
    #[cfg(not(unix))]
    {
        let _ = (path, mode);
        Ok(())
    }
}

/// `fs.writeFileSync(path, text, { mode: 0o600 })`: the mode only for a
/// file it makes.
fn write_private(path: &str, text: &str) -> std::io::Result<()> {
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    o.open(path)?.write_all(text.as_bytes())
}

/// bun's own words for an `fs` call that threw.
fn fs_fail(e: &std::io::Error, syscall: &str, path: &str) -> String {
    crate::profiles_write::fs_message(e, syscall, Some(std::path::Path::new(path)))
}

/// `JSON.parse(fs.readFileSync(path, "utf8"))` in a try: `None` when either
/// throws (or the JSON is one only JavaScript reads).
fn read_json(path: &str) -> Option<Value> {
    std::fs::read(path).ok().and_then(|bytes| js::json_parse(&String::from_utf8_lossy(&bytes)).ok().flatten())
}

/// `JSON.parse(fs.readFileSync(path, "utf8"))` where a throw is the
/// command's error: the file's read error in bun's words; JSON that does not
/// parse is `not_a_job`.
fn read_job(path: &str) -> Value {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) if settings::is_dir_read(&e, path) => cli::fail("EISDIR: illegal operation on a directory, read"),
        Err(e) => cli::fail(&fs_fail(&e, "open", path)),
    };
    match js::json_parse(&String::from_utf8_lossy(&bytes)) {
        Ok(Some(v)) => v,
        _ => not_a_job(path),
    }
}

/// A job file the JavaScript would fail on in its runtime's words (JSON
/// that does not parse, a job that is not an object, fields of other types):
/// one plain line, exit 1 (Rust-only).
fn not_a_job(path: &str) -> ! {
    cli::fail(&format!("{path}: not a job file slack-hub wrote"))
}

/// The `.json` files of the jobs directory, in the order readdirSync lists
/// them; none when it cannot be read.
fn job_files(dir: &str) -> Vec<String> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    rd.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|f| f.ends_with(".json")).map(|f| settings::join(dir, &f)).collect()
}

/// `${v}` in a template literal.
fn tmpl(v: Option<&Value>) -> String {
    js::to_string(v)
}

/// `j.key` of a parsed JSON value: an object's own property, `undefined`
/// for anything else.
fn prop<'a>(j: &'a Value, key: &str) -> Option<&'a Value> {
    j.as_object().and_then(|o| o.get(key))
}

/// A child's environment: `process.env` as the TypeScript has it by then.
fn command(cfg: &Config, program: &std::path::Path) -> std::process::Command {
    let mut c = std::process::Command::new(program);
    c.current_dir(&cfg.cwd).env_clear().envs(cfg.child_vars());
    c
}

/// main()'s `--async`: the job written, the worker started (detached, no
/// stdio), and where to look printed.
pub fn queue(cfg: &Config, who: Option<&str>, q: Queued) -> ! {
    let state = state_dir(cfg);
    let jobs_dir = settings::join(&state, "jobs");
    let last_failed_file = settings::join(&state, "last-failed.json");
    if let Err(e) = make_private_dirs(&jobs_dir) {
        cli::fail(&fs_fail(&e, "mkdir", &jobs_dir))
    }
    for d in [&jobs_dir, &state] {
        if let Err(e) = chmod(d, 0o700) {
            cli::fail(&fs_fail(&e, "chmod", d))
        }
    }
    let last_failed = if std::path::Path::new(&last_failed_file).exists() { read_json(&last_failed_file) } else { None };
    let mut in_flight: Vec<Value> = Vec::new();
    for f in job_files(&jobs_dir) {
        let Some(j) = read_json(&f) else { continue };
        if j.is_null() {
            continue; // `j.status` throws, in a try
        }
        let status = prop(&j, "status");
        if matches!(status, Some(Value::String(s)) if s == "queued" || s == "running") {
            let mut o = Map::new();
            for k in ["jobId", "status", "target"] {
                if let Some(v) = prop(&j, k) {
                    o.insert(k.into(), v.clone());
                }
            }
            in_flight.push(Value::Object(o));
        }
    }
    // `-` reads stdin, but the detached worker has none: it goes in the job.
    let stdin = if q.args.iter().any(|a| a == "-") && !std::io::stdin().is_terminal() {
        let mut buf = Vec::new();
        // What could be read before an error is what there is.
        let _ = std::io::stdin().read_to_end(&mut buf);
        Some(String::from_utf8_lossy(&buf).into_owned())
    } else {
        None
    };
    let id = job_id();
    let job_file = settings::join(&jobs_dir, &format!("{id}.json"));
    let mut job = Map::new();
    job.insert("jobId".into(), json!(id));
    job.insert("status".into(), json!("queued"));
    job.insert("target".into(), json!(q.args.join(" ")));
    job.insert("createdAt".into(), json!(scope::now_iso()));
    job.insert("callback".into(), q.callback.as_ref().map_or(Value::Null, |c| json!(c)));
    job.insert("forwardArgs".into(), json!(q.args));
    if let Some(w) = who {
        job.insert("who".into(), json!(w));
    }
    if let Some(s) = &stdin {
        job.insert("stdin".into(), json!(s));
    }
    if let Err(e) = write_private(&job_file, &js::stringify_pretty(&Value::Object(job.clone()))) {
        cli::fail(&fs_fail(&e, "open", &job_file))
    }
    let started = crate::package::exe().and_then(|exe| {
        let mut c = command(cfg, &exe);
        c.args(["_post-worker", &job_file]).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
        // `detached: true`: a session of its own, so it outlives this one.
        #[cfg(unix)]
        // SAFETY: setsid is async-signal-safe and touches nothing of the parent.
        unsafe {
            std::os::unix::process::CommandExt::pre_exec(&mut c, || {
                libc::setsid();
                Ok(())
            });
        }
        c.spawn().map(drop)
    });
    if let Err(e) = started {
        // Nobody will run it: said here, and kept where the next `--async`
        // and `slack jobs` look.
        let error = format!("the worker could not be started: {e}");
        job.shift_remove("stdin");
        job.insert("status".into(), json!("failed"));
        job.insert("finishedAt".into(), json!(scope::now_iso()));
        job.insert("error".into(), json!(error));
        let _ = write_private(&job_file, &js::stringify_pretty(&Value::Object(job)));
        let failed = json!({ "jobId": id, "target": q.args.join(" "), "error": error, "finishedAt": scope::now_iso() });
        let _ = write_private(&last_failed_file, &js::stringify_pretty(&failed));
        cli::fail(&format!("Error: not queued, nothing was sent (job: {id}): {error}"));
    }
    if q.args.iter().any(|a| a == "--json") {
        let mut o = Map::new();
        o.insert("ok".into(), json!(true));
        o.insert("queued".into(), json!(true));
        o.insert("jobId".into(), json!(id));
        o.insert("statusFile".into(), json!(job_file));
        if let Some(lf) = last_failed.as_ref().filter(|v| js::truthy(Some(v))) {
            o.insert("lastFailed".into(), lf.clone());
        }
        if !in_flight.is_empty() {
            o.insert("inFlight".into(), Value::Array(in_flight));
        }
        out::out(&js::stringify(&Value::Object(o)));
    } else {
        if let Some(lf) = last_failed.as_ref().filter(|v| js::truthy(Some(v))) {
            out::err(&format!("⚠ Last post failed (job: {}, target: {}): {}", tmpl(prop(lf, "jobId")), tmpl(prop(lf, "target")), tmpl(prop(lf, "error"))));
        }
        if !in_flight.is_empty() {
            let list = in_flight.iter().map(|j| format!("{}[{}]", tmpl(prop(j, "jobId")), tmpl(prop(j, "status")))).collect::<Vec<_>>().join(", ");
            out::err(&format!("⏳ In-flight posts ({}): {list}", in_flight.len()));
        }
        out::out(&format!("✓ Queued (job: {id}) · check: slack jobs {id}"));
    }
    out::exit(0)
}

/// `(s).trim()`, then the last `n` UTF-16 code units (`.slice(-n)`).
fn tail_utf16(s: &str, n: usize) -> String {
    let u: Vec<u16> = js::trim(s).encode_utf16().collect();
    String::from_utf16_lossy(&u[u.len().saturating_sub(n)..])
}

/// The `_post-worker <jobFile>` handler: the queued command run (as `@who`,
/// with its stdin), its end recorded, the callback run.
pub fn worker(ready: &Ready, argv: &Argv) -> ! {
    let cfg = &ready.cfg;
    let job_file = js::to_string(argv.get("jobFile"));
    let last_failed_file = settings::join(&scope::dirname(&scope::dirname(&job_file)), "last-failed.json");
    let Value::Object(mut job) = read_job(&job_file) else { not_a_job(&job_file) };
    // `${job.who}`, `...job.forwardArgs` (each `String(a)`; a string spreads
    // into its characters), `job.callback` as bash's command.
    let who = job.get("who").filter(|w| js::truthy(Some(w))).map(|w| js::to_string(Some(w)));
    let forward: Vec<String> = match job.get("forwardArgs") {
        Some(Value::Array(fwd)) => fwd.iter().map(|a| js::to_string(Some(a))).collect(),
        Some(Value::String(s)) => s.chars().map(String::from).collect(),
        _ => not_a_job(&job_file),
    };
    let callback = job.get("callback").filter(|c| js::truthy(Some(c))).map(|c| js::to_string(Some(c)));
    let input = match job.get("stdin") {
        Some(Value::String(s)) => Some(s.clone()),
        _ => None,
    };
    job.insert("status".into(), json!("running"));
    job.insert("startedAt".into(), json!(scope::now_iso()));
    let save = |job: &Map<String, Value>, path: &str| {
        if let Err(e) = write_private(path, &js::stringify_pretty(&Value::Object(job.clone()))).and_then(|()| chmod(path, 0o600)) {
            cli::fail(&fs_fail(&e, "open", path))
        }
    };
    save(&job, &job_file);

    // spawnSync(process.execPath, [script, @who?, ...forwardArgs]): this binary.
    let mut args: Vec<String> = who.iter().map(|w| format!("@{w}")).collect();
    args.extend(forward);
    let mut unstarted = None;
    let ran = crate::package::exe().map_err(|e| unstarted = Some(e.to_string())).ok().and_then(|exe| {
        let mut c = command(cfg, &exe);
        c.args(&args).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
        let mut child = c.spawn().map_err(|e| unstarted = Some(e.to_string())).ok()?;
        let mut pipe = child.stdin.take()?;
        let text = input.clone().unwrap_or_default();
        let feeder = std::thread::spawn(move || {
            let _ = pipe.write_all(text.as_bytes());
        });
        let output = child.wait_with_output().ok();
        let _ = feeder.join();
        output
    });
    let (status, stdout, stderr) = match &ran {
        Some(o) => (o.status.code(), String::from_utf8_lossy(&o.stdout).into_owned(), String::from_utf8_lossy(&o.stderr).into_owned()),
        None => (None, String::new(), unstarted.map_or_else(String::new, |e| format!("the command could not be started: {e}"))),
    };
    job.shift_remove("stdin"); // the message is not kept once it is sent
    job.insert("finishedAt".into(), json!(scope::now_iso()));
    if status == Some(0) {
        let trimmed = js::trim(&stdout);
        let last = trimmed.rsplit('\n').next().filter(|l| !l.is_empty()).unwrap_or("{}");
        job.insert("status".into(), json!("done"));
        if let Ok(Some(o)) = js::json_parse(last) {
            if !o.is_null() {
                // `job.ts = out.ts`: an undefined one is not written.
                for k in ["ts", "permalink"] {
                    match prop(&o, k) {
                        Some(v) => job.insert(k.into(), v.clone()),
                        None => job.shift_remove(k),
                    };
                }
            }
        }
        let _ = std::fs::remove_file(&last_failed_file);
    } else {
        job.insert("status".into(), json!("failed"));
        let text = [&stderr, &stdout].into_iter().find(|s| !s.is_empty()).cloned().unwrap_or_else(|| format!("exit {}", status.map_or("null".into(), |s| s.to_string())));
        let error = tail_utf16(&text, 500);
        job.insert("error".into(), json!(error));
        let mut lf = Map::new();
        lf.insert("jobId".into(), job.get("jobId").cloned().unwrap_or(Value::Null));
        lf.insert("target".into(), job.get("target").cloned().unwrap_or(Value::Null));
        if job.get("jobId").is_none() {
            lf.shift_remove("jobId");
        }
        if job.get("target").is_none() {
            lf.shift_remove("target");
        }
        lf.insert("error".into(), json!(error));
        lf.insert("finishedAt".into(), job.get("finishedAt").cloned().unwrap_or(Value::Null));
        save(&lf, &last_failed_file);
    }
    save(&job, &job_file);
    if let Some(cb) = callback {
        let s = |k: &str| match job.get(k) {
            Some(v) if js::truthy(Some(v)) => js::to_string(Some(v)),
            _ => String::new(),
        };
        let mut c = command(cfg, std::path::Path::new("bash"));
        c.args(["-lc", &cb]).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
        if let Some(id) = job.get("jobId") {
            c.env("SLACK_POST_JOB_ID", js::to_string(Some(id)));
        }
        c.env("SLACK_POST_STATUS", s("status")).env("SLACK_POST_TS", s("ts")).env("SLACK_POST_PERMALINK", s("permalink")).env("SLACK_POST_ERROR", s("error"));
        let _ = c.status();
    }
    out::exit(0)
}

/// `a.localeCompare(b)` for the times jobs are stamped with (an ISO date):
/// ICU's root collation, punctuation before digits before letters. `None`
/// for any other text.
fn iso_order(a: &str, b: &str) -> Option<std::cmp::Ordering> {
    let rank = |c: char| -> Option<u32> {
        Some(match c {
            '-' => 0,
            ':' => 1,
            '.' => 2,
            '+' => 3,
            '0'..='9' => 10 + (c as u32 - '0' as u32),
            'T' => 40,
            'Z' => 41,
            _ => return None,
        })
    };
    let ra = a.chars().map(rank).collect::<Option<Vec<u32>>>()?;
    let rb = b.chars().map(rank).collect::<Option<Vec<u32>>>()?;
    Some(ra.cmp(&rb))
}

/// `stripTerminalControls(v)`: a string only (anything else throws).
fn strip(v: Option<&Value>) -> Option<String> {
    match v {
        Some(Value::String(s)) => Some(gate::strip_terminal_controls(s)),
        _ => None,
    }
}

/// The `jobs [jobId]` handler.
pub fn jobs(ready: &Ready, argv: &Argv) -> ! {
    let cfg = &ready.cfg;
    let jobs_dir = settings::join(&state_dir(cfg), "jobs");
    let json_out = js::truthy(argv.get("json"));
    let id = argv.get("jobId");
    if js::truthy(id) {
        let id = &js::to_string(id);
        let job_file = settings::join(&jobs_dir, &format!("{id}.json"));
        let named = !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit() || b.is_ascii_lowercase() || b == b'-');
        if !named || !std::path::Path::new(&job_file).exists() {
            out::err(&format!("Error: job not found: {id} (list them: slack jobs)"));
            out::exit(1)
        }
        let mut j = read_job(&job_file);
        match &mut j {
            Value::Null => not_a_job(&job_file),
            Value::Object(o) => {
                o.shift_remove("stdin");
            }
            _ => {}
        }
        if json_out {
            out::out(&js::stringify(&j));
            out::exit(0)
        }
        let Some(target) = (match prop(&j, "target") {
            None | Some(Value::Null) => Some(String::new()),
            v => strip(v),
        }) else {
            not_a_job(&job_file)
        };
        let error = match prop(&j, "error") {
            v if !js::truthy(v) => None,
            v => Some(strip(v).unwrap_or_else(|| not_a_job(&job_file))),
        };
        let who = prop(&j, "who").filter(|w| js::truthy(Some(w))).map(|w| format!(" as @{}", tmpl(Some(w)))).unwrap_or_default();
        out::out(&format!("job {}: {}{who}", tmpl(prop(&j, "jobId")), tmpl(prop(&j, "status"))));
        out::out(&format!("  command: slack {target}"));
        for k in ["createdAt", "startedAt", "finishedAt", "permalink"] {
            if let Some(v) = prop(&j, k).filter(|v| js::truthy(Some(v))) {
                out::out(&format!("  {k}: {}", tmpl(Some(v))));
            }
        }
        if let Some(e) = error {
            out::out(&format!("  output:\n{}", e.split('\n').map(|l| format!("    {l}")).collect::<Vec<_>>().join("\n")));
        }
        out::exit(0)
    }

    let mut jobs: Vec<(String, Value)> = Vec::new();
    for f in job_files(&jobs_dir) {
        // None: half-written.
        if let Some(j) = read_json(&f) {
            jobs.push((f, j));
        }
    }
    // `x.createdAt` of null throws; a createdAt that is not a string has no
    // localeCompare (or replace).
    let created = |j: &Value| -> Option<String> {
        match prop(j, "createdAt") {
            None | Some(Value::Null) => Some(String::new()),
            Some(Value::String(s)) => Some(s.clone()),
            Some(_) => None,
        }
    };
    if let Some((f, _)) = jobs.iter().find(|(_, j)| j.is_null() || created(j).is_none()) {
        not_a_job(f)
    }
    // `(y.createdAt ?? "").localeCompare(x.createdAt ?? "")`: the stamps
    // slack-hub writes as ICU orders them; any other text by a plain
    // caseless order (Rust-only: ICU's full collation is not carried over).
    jobs.sort_by(|(_, x), (_, y)| {
        let (a, b) = (created(y).unwrap_or_default(), created(x).unwrap_or_default());
        iso_order(&a, &b).unwrap_or_else(|| a.to_lowercase().cmp(&b.to_lowercase()).then(a.cmp(&b)))
    });
    let mut jobs: Vec<(String, Value)> = jobs;
    // `.slice(0, Math.max(1, argv.limit))`.
    let limit = js::to_number(argv.get("limit"));
    let keep = if limit.is_nan() { 0.0 } else { limit.max(1.0) };
    if keep < jobs.len() as f64 {
        jobs.truncate(keep as usize);
    }
    if json_out {
        for (_, j) in &jobs {
            let mut o = Map::new();
            for k in ["jobId", "status", "createdAt", "finishedAt", "permalink", "error"] {
                if let Some(v) = prop(j, k) {
                    o.insert(k.into(), v.clone());
                }
            }
            out::out(&js::stringify(&Value::Object(o)));
        }
        out::exit(0)
    }
    if jobs.is_empty() {
        out::out("No --async jobs yet.");
        out::exit(0)
    }
    let mut lines = Vec::new();
    for (f, j) in &jobs {
        let Some(Value::String(status)) = prop(j, "status") else { not_a_job(f) };
        let when = js::slice_utf16(&created(j).unwrap_or_default().replacen('T', " ", 1), 19);
        let what = match status.as_str() {
            "done" => match prop(j, "permalink") {
                None | Some(Value::Null) => Some(String::new()),
                v => strip(v),
            },
            "failed" => match prop(j, "error") {
                None | Some(Value::Null) => Some(String::new()),
                Some(Value::String(e)) => Some(gate::strip_terminal_controls(e.rsplit('\n').next().unwrap_or(""))),
                Some(_) => None,
            },
            _ => Some(String::new()),
        };
        let Some(what) = what else { not_a_job(f) };
        lines.push(format!("{when}  {}  {}  {}", tmpl(prop(j, "jobId")), js::pad_end_slice(status, js::utf16_len(status).max(7), ' '), js::slice_utf16(&what, 120)));
    }
    for l in lines {
        out::out(&l);
    }
    out::exit(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queue_options() {
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let q = async_command_args(&a(&["send", "#c", "hi", "--async", "--async-callback", "echo x"])).unwrap();
        assert!(q.enabled);
        assert_eq!(q.args, a(&["send", "#c", "hi"]));
        assert_eq!(q.callback.as_deref(), Some("echo x"));
        let q = async_command_args(&a(&["send", "--", "--async"])).unwrap();
        assert!(!q.enabled);
        assert_eq!(q.args, a(&["send", "--", "--async"]));
        assert!(!async_command_args(&a(&["send", "--async", "--help"])).unwrap().enabled);
        assert_eq!(async_command_args(&a(&["x", "--async-callback"])).err().as_deref(), Some("--async-callback needs a command"));
        assert_eq!(async_command_args(&a(&["x", "--async-callback", "--"])).err().as_deref(), Some("--async-callback needs a command"));
        assert_eq!(async_command_args(&a(&["x", "--async-callback=cb"])).unwrap().callback.as_deref(), Some("cb"));
    }

    #[test]
    fn ids_and_orders() {
        assert_eq!(base36(0), "0");
        assert_eq!(base36(1_764_750_000_000), "mipql2tc");
        let id = job_id();
        assert!(id.len() >= 10 && id.bytes().all(|b| b.is_ascii_digit() || b.is_ascii_lowercase() || b == b'-'));
        assert_eq!(iso_order("2026-12-03T08:00:00.000Z", "2026-12-03T09:00:00.000Z"), Some(std::cmp::Ordering::Less));
        assert_eq!(iso_order("", "2026"), Some(std::cmp::Ordering::Less));
        assert_eq!(iso_order("a", "b"), None);
        assert_eq!(tail_utf16("  abcdef \n", 3), "def");
    }
}
