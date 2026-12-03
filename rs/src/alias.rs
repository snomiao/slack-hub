//! `slack init [dir]` and `slack alias ls|set|unset|who|import` (ts/cli.ts
//! 6698-6835), over rs/src/scope.rs (ts/scope.ts's writers) and
//! rs/src/settings.rs (its readers). `alias set` resolves its target with
//! rs/src/resolve.rs and rs/src/target.rs (messagePlace is put together
//! here from them). Each is a `Native::Handler`: yargs.rs has read the
//! command line and main() has run the middleware before it is called.

use crate::api::{self, Api};
use crate::config::Config;
use crate::middleware::Ready;
use crate::scope::{self, Fail};
use crate::settings::{self, Scope, Subscription};
use crate::yaml::{Js, Obj};
use crate::yargs::Argv;
use crate::{js, newlines, out, resolve, target};
use serde_json::Value;

// ─────────────────────────────── arguments ───────────────────────────────

/// A string argument the commands here take as it is (a positional, or an
/// option yargs reads as a string): absent (`None`), or one string. Anything
/// else (an option given twice is an array) goes to the JavaScript.
pub fn string(argv: &Argv, key: &str) -> Result<Option<String>, Fail> {
    match argv.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err(Fail::HandBack),
    }
}

/// A string argument yargs always gives (a demanded positional or option).
pub fn required(argv: &Argv, key: &str) -> Result<String, Fail> {
    string(argv, key)?.ok_or(Fail::HandBack)
}

/// `argv[key]` in a JavaScript condition (`if (argv.json)`).
pub fn truthy(argv: &Argv, key: &str) -> bool {
    js::truthy(argv.get(key))
}

/// `argv[key] !== undefined`, and what it is then, as a value to write.
pub fn given(argv: &Argv, key: &str) -> Option<Js> {
    argv.get(key).filter(|v| !v.is_null()).map(Js::from_json)
}

/// `findScope(argv.dir)`: the scope above `--dir`, else the working directory's.
fn scope_of(cfg: &Config, argv: &Argv) -> Result<Scope, Fail> {
    Ok(match string(argv, "dir")? {
        Some(d) => settings::find_scope_at(cfg, &d)?,
        None => settings::find_scope(cfg)?,
    })
}

// ─────────────────────────────── handlers ───────────────────────────────

pub fn init(ready: &Ready, argv: &Argv) -> ! {
    scope::serve(|| cmd_init(ready, argv))
}

/// `alias ls` (`list`).
pub fn ls(ready: &Ready, argv: &Argv) -> ! {
    scope::serve(|| cmd_ls(ready, argv))
}

pub fn set(ready: &Ready, argv: &Argv) -> ! {
    scope::serve(|| cmd_set(ready, argv))
}

/// `alias unset` (`rm`).
pub fn unset(ready: &Ready, argv: &Argv) -> ! {
    scope::serve(|| cmd_unset(ready, argv))
}

pub fn who(ready: &Ready, argv: &Argv) -> ! {
    scope::serve(|| cmd_who(ready, argv))
}

pub fn import(ready: &Ready, argv: &Argv) -> ! {
    scope::serve(|| cmd_import(ready, argv))
}

// ─────────────────────────────── commands ───────────────────────────────

/// `init`: create (or complete) `<dir>/.slack-hub/`.
fn cmd_init(ready: &Ready, argv: &Argv) -> Result<i32, Fail> {
    let dir = required(argv, "dir")?;
    let mut settings = Obj::default();
    for (opt, key) in [("prefix", "prefix"), ("channel", "channel")] {
        if truthy(argv, opt) {
            settings.set(key.into(), given(argv, opt).ok_or(Fail::HandBack)?);
        }
    }
    // As the middleware left it: `@bot` turns a given --as-bot (or --no-as-bot) on.
    if let Some(b) = given(argv, "as-bot") {
        settings.set("as_bot".into(), b);
    }
    let plan = scope::init_check(&ready.cfg, &dir, &settings)?;
    let created = scope::init_apply(&ready.cfg, &plan)?;
    if created.is_empty() {
        out::out(&format!("{}: already set up", plan.dir));
    } else {
        out::out(&format!("{}: created {}", plan.dir, created.join(", ")));
    }
    Ok(0)
}

/// An alias as `alias ls --json` lists it: the subscription, then name and file.
fn alias_json(a: &settings::Alias) -> Js {
    let mut o = Obj::default();
    o.set("channel".into(), Js::Str(a.sub.channel.clone()));
    for (k, v) in [("thread_ts", &a.sub.thread_ts), ("added", &a.sub.added), ("note", &a.sub.note)] {
        if let Some(v) = v {
            o.set(k.into(), Js::Str(v.clone()));
        }
    }
    o.set("name".into(), Js::Str(a.name.clone()));
    o.set("file".into(), Js::Str(a.file.into()));
    Js::Obj(o)
}

/// `alias ls`: the aliases of the nearest scope.
fn cmd_ls(ready: &Ready, argv: &Argv) -> Result<i32, Fail> {
    let scope = settings::find_scope(&ready.cfg)?;
    let all = settings::list_aliases(&scope)?;
    if truthy(argv, "json") {
        out::out(&Js::Arr(all.iter().map(alias_json).collect()).to_json());
        return Ok(0);
    }
    for a in &all {
        let note = a.sub.note.as_deref().filter(|n| !n.is_empty()).map(|n| format!("\t{n}")).unwrap_or_default();
        out::out(&format!("{}\t{}\t{}\t{}{note}", a.name, a.sub.channel, a.sub.thread_ts.as_deref().unwrap_or("-"), a.file));
    }
    if all.is_empty() {
        let hint = if scope.global { " (no .slack-hub/ above here: `slack init` makes one)" } else { "" };
        out::err(&format!("no aliases in {}{hint}", scope.dir));
    }
    Ok(0)
}

/// A failed request, as the handler throws it.
fn api_fail(e: api::Fail) -> Fail {
    match e {
        api::Fail::HandBack => Fail::HandBack,
        e => Fail::Error(e.message()),
    }
}

/// ts/cli.ts parseTargetThread, its throw an Error.
fn target_thread(cfg: &Config, s: &str) -> Result<target::Ref, Fail> {
    target::parse_target_thread(cfg, s, true).map_err(|_| Fail::HandBack)?.map_err(Fail::Error)
}

/// ts/cli.ts MessagePlace.
struct Place {
    channel: String,
    ts: String,
    root: String,
}

/// ts/cli.ts messagePlace: the channel and thread root of the message a
/// permalink (or `#chan:<ts>`, or an alias of a thread) names. A permalink's
/// `?thread_ts=` settles it; otherwise one reply is read, since a reply's bare
/// permalink looks like a root's.
fn message_place(api: &Api, cfg: &Config, token: &str, t: &str, cookie: Option<&str>) -> Result<Place, Fail> {
    let (r, ts, root) = match target::parse_slack_permalink(t) {
        Some(url) => (url.channel, url.ts, url.thread_ts),
        None => {
            let p = target_thread(cfg, t)?;
            (p.r#ref, p.ts, None)
        }
    };
    let Some(ts) = ts else { return Err(Fail::Error(format!("--to needs a message permalink (or #chan:<ts>), got \"{t}\""))) };
    let channel = resolve::resolve_channel(api, token, &r, cookie).map_err(api_fail)?;
    let root = match root {
        Some(root) => root,
        None => match api.get(token, "conversations.replies", &[("channel", channel.as_str()), ("ts", ts.as_str()), ("limit", "1")], cookie) {
            Ok(mut resp) => {
                newlines::repair_messages(&mut resp).map_err(|_| Fail::HandBack)?;
                let msgs = match js::get(Some(&resp), "messages") {
                    None | Some(Value::Null) => &[][..],
                    Some(Value::Array(a)) => a.as_slice(),
                    // `msgs.map` is not a function: bun's TypeError.
                    Some(_) => return Err(Fail::HandBack),
                };
                let own = msgs.iter().find(|m| m.get("ts").and_then(Value::as_str) == Some(ts.as_str())).or_else(|| msgs.first()).filter(|m| m.is_object());
                match own.and_then(|m| m.get("thread_ts")) {
                    Some(Value::String(t)) => t.clone(),
                    _ => ts.clone(),
                }
            }
            // A top-level message nobody answered has no thread to read.
            Err(e) if e.message().contains("thread_not_found") => ts.clone(),
            Err(e) => return Err(api_fail(e)),
        },
    };
    Ok(Place { channel, ts, root })
}

/// `alias set`: name a channel or a thread (a reply's permalink names its
/// root) in settings.local.yml, or with --shared settings.yml.
fn cmd_set(ready: &Ready, argv: &Argv) -> Result<i32, Fail> {
    let cfg = &ready.cfg;
    let (name, target) = (required(argv, "name")?, required(argv, "target")?);
    // `argv.note ? { note: argv.note } : {}`: one note, or none.
    let note = if truthy(argv, "note") { Some(required(argv, "note")?) } else { None };
    let shared = truthy(argv, "shared");
    let token = ready.token.clone().ok_or(Fail::HandBack)?;
    ready.tok();
    let cookie = ready.cookie.as_deref();
    let scope = scope_of(cfg, argv)?;
    // What would hand back at the write, decided before the first request.
    scope::settings_check(&scope, shared)?;
    if let Err(settings::Fail::HandBack) = settings::list_aliases(&scope) {
        return Err(Fail::HandBack);
    }
    let api = Api::new(cfg).map_err(|_| Fail::HandBack)?;
    let threaded = target::parse_slack_permalink(&target).is_some_and(|u| u.ts.is_some()) || target_thread(cfg, &target)?.ts.is_some();
    let (channel, thread, reply_note) = if threaded {
        let place = message_place(&api, cfg, &token, &target, cookie)?;
        let reply_note = if place.root != place.ts { format!(" ({} is a reply: named its thread root)", place.ts) } else { String::new() };
        (place.channel, Some(place.root), reply_note)
    } else {
        let r = target_thread(cfg, &target)?.r#ref;
        (resolve::resolve_channel(&api, &token, &r, cookie).map_err(api_fail)?, None, String::new())
    };
    let sub = Subscription { channel: channel.clone(), thread_ts: thread.clone(), added: None, note };
    let before = match scope::set_alias(cfg, &scope, &name, &sub, shared, false) {
        Ok(b) => b,
        Err(Fail::Restricted(m)) => {
            out::err(&format!("Error: {m}"));
            return Ok(2);
        }
        Err(f) => return Err(f),
    };
    let was = match before {
        Some(b) if b.channel != channel || b.thread_ts != thread => format!(" (was {} {})", b.channel, b.thread_ts.as_deref().unwrap_or("-")),
        _ => String::new(),
    };
    out::out(&format!("{name} → {channel} {}{reply_note}{was}  [{}]", thread.as_deref().unwrap_or("-"), scope.dir));
    Ok(0)
}

/// `alias unset`: remove one from settings.local.yml (or with --shared, settings.yml).
fn cmd_unset(ready: &Ready, argv: &Argv) -> Result<i32, Fail> {
    let cfg = &ready.cfg;
    let name = required(argv, "name")?;
    let scope = scope_of(cfg, argv)?;
    match scope::unset_alias(cfg, &scope, &name, truthy(argv, "shared")) {
        Ok(scope::Unset::Removed) => {
            out::out(&format!("{name} removed  [{}]", scope.dir));
            Ok(0)
        }
        Ok(scope::Unset::Absent) => {
            out::err(&format!("no alias \"{name}\" in {}", scope.dir));
            Ok(2)
        }
        Ok(scope::Unset::InSettingsYml) => {
            out::err(&format!("\"{name}\" is defined in {}/settings.yml: edit that file to remove it", scope.dir));
            Ok(2)
        }
        Err(Fail::Restricted(m)) => {
            out::err(&format!("Error: {m}"));
            Ok(2)
        }
        Err(f) => Err(f),
    }
}

/// `alias who`: which registered scopes subscribe a thread.
fn cmd_who(ready: &Ready, argv: &Argv) -> Result<i32, Fail> {
    let (channel, ts) = (required(argv, "channel")?, required(argv, "ts")?);
    let scopes = scope::registered_scopes(&ready.cfg)?;
    let hits = scope::who_subscribes(&scopes, &channel, &ts)?;
    if truthy(argv, "json") {
        let list = hits
            .iter()
            .map(|a| {
                let mut o = Obj::default();
                o.set("dir".into(), Js::Str(scope::dirname(&a.scope.dir)));
                o.set("scope".into(), Js::Str(a.scope.dir.clone()));
                o.set("alias".into(), Js::Str(a.name.clone()));
                o.set("file".into(), Js::Str(a.file.into()));
                Js::Obj(o)
            })
            .collect();
        out::out(&Js::Arr(list).to_json());
    } else {
        for a in &hits {
            out::out(&format!("{}\t{}", scope::dirname(&a.scope.dir), a.name));
        }
    }
    Ok(if hits.is_empty() { 2 } else { 0 })
}

/// `readFileSync(path, "utf8")` of the TSV, or the error bun throws.
fn read_tsv(path: &str) -> Result<String, Fail> {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(scope::fs_error(&e, "open", path)),
        Err(e) if cfg!(unix) && e.raw_os_error() == Some(21) => return Err(Fail::Error("EISDIR: illegal operation on a directory, read".into())),
        Err(_) => return Err(Fail::HandBack),
    };
    String::from_utf8(bytes).map_err(|_| Fail::HandBack)
}

/// `alias import`: a legacy allowlist.tsv (`<thread_ts> TAB <lane>`) into each
/// lane's settings.yml, as `t-<ts>` subscriptions.
fn cmd_import(ready: &Ready, argv: &Argv) -> Result<i32, Fail> {
    let cfg = &ready.cfg;
    let (tsv, channel) = (required(argv, "tsv")?, required(argv, "channel")?);
    // `argv["lane-dir"] ?? []`, each `String(kv)`: an array of strings here.
    let lane_dirs: Vec<String> = match argv.get("lane-dir") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(a)) => a.iter().map(|v| v.as_str().map(str::to_string)).collect::<Option<_>>().ok_or(Fail::HandBack)?,
        Some(_) => return Err(Fail::HandBack),
    };
    // A Map: a lane given twice keeps its place and takes the later dir.
    let mut dirs: Vec<(String, String)> = Vec::new();
    for kv in &lane_dirs {
        let Some(eq) = kv.find('=').filter(|&i| i > 0) else {
            out::err(&format!("Error: --lane-dir {kv}: want <lane>=<dir>"));
            return Ok(2);
        };
        let (lane, dir) = (&kv[..eq], &kv[eq + 1..]);
        match dirs.iter_mut().find(|(l, _)| l == lane) {
            Some(slot) => slot.1 = dir.to_string(),
            None => dirs.push((lane.to_string(), dir.to_string())),
        }
    }
    let text = read_tsv(&tsv)?;
    let mut actions: Vec<(String, String)> = Vec::new();
    let mut skipped: Vec<(String, usize)> = Vec::new();
    for line in text.split('\n') {
        let mut cols = js::trim(line).split('\t');
        let (ts, lane) = (cols.next().unwrap_or(""), cols.next().unwrap_or(""));
        if ts.is_empty() || line.starts_with('#') || lane.is_empty() {
            continue;
        }
        match dirs.iter().find(|(l, _)| l == lane) {
            // `!dir`: an empty one (`--lane-dir x=`) is no dir.
            Some((_, dir)) if !dir.is_empty() && settings::is_ts(ts) => actions.push((ts.to_string(), dir.clone())),
            _ => match skipped.iter_mut().find(|(l, _)| l == lane) {
                Some(slot) => slot.1 += 1,
                None => skipped.push((lane.to_string(), 1)),
            },
        }
    }
    // Everything that could hand back, before the first write.
    for (_, dir) in &actions {
        let plan = scope::init_check(cfg, dir, &Obj::default())?;
        let s = Scope { dir: plan.dir, global: false };
        scope::settings_check(&s, true)?;
        if let Err(settings::Fail::HandBack) = settings::list_aliases(&s) {
            return Err(Fail::HandBack);
        }
    }
    let note = "imported from legacy allowlist".to_string();
    for (ts, dir) in &actions {
        let plan = scope::init_check(cfg, dir, &Obj::default())?;
        scope::init_apply(cfg, &plan)?;
        let s = Scope { dir: plan.dir, global: false };
        let sub = Subscription { channel: channel.clone(), thread_ts: Some(ts.clone()), added: None, note: Some(note.clone()) };
        scope::set_alias(cfg, &s, &format!("t-{ts}"), &sub, true, false)?;
    }
    out::out(&format!("imported {} subscription(s)", actions.len()));
    for (lane, n) in &skipped {
        out::err(&format!("skipped {n} line(s) for lane \"{lane}\" (no --lane-dir, or not a ts)"));
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use crate::yargs::handler_argv;

    /// The arguments the handlers read, as yargs gives them.
    #[test]
    fn argv_as_the_handlers_read_it() {
        let a = handler_argv(&["init", "--no-as-bot", "--prefix", "[x]"]).unwrap();
        assert_eq!((super::required(&a, "dir").unwrap().as_str(), super::given(&a, "as-bot")), (".", Some(crate::yaml::Js::Bool(false))));
        let a = handler_argv(&["alias", "import", "t.tsv", "--channel", "C1", "--lane-dir", "x=a", "y=b"]).unwrap();
        assert_eq!(a.get("lane-dir"), Some(&serde_json::json!(["x=a", "y=b"])));
        let a = handler_argv(&["alias", "rm", "x", "--shared"]).unwrap();
        assert!(super::truthy(&a, "shared"));
    }
}
