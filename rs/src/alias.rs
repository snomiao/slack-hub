//! `slack init [dir]` and `slack alias ls|unset|who|import` (ts/cli.ts
//! 6698-6835), over rs/src/scope.rs (ts/scope.ts's writers) and
//! rs/src/settings.rs (its readers).
//!
//! `alias set` stays with the JavaScript: it resolves its target (a
//! permalink, `#chan:<ts>` or `#chan`) with Slack, which waits for the
//! resolvers of build/rs-p3. Every argument shape not parsed here, `--help`
//! included, is handed back too.

use crate::cli::{self, Kind, Opt, GLOBAL};
use crate::scope::{self, Fail};
use crate::settings::{self, Scope, Subscription};
use crate::yaml::{Js, Obj};
use crate::{identity, js, out};

const PREFIX: Opt = Opt { names: &["--prefix"], kind: Kind::Name };
const CHANNEL: Opt = Opt { names: &["--channel"], kind: Kind::Name };
const AS_BOT: Opt = Opt { names: &["--as-bot"], kind: Kind::Flag };
const JSON: Opt = Opt { names: &["--json"], kind: Kind::Flag };
const SHARED: Opt = Opt { names: &["--shared"], kind: Kind::Flag };
const DIR: Opt = Opt { names: &["--dir"], kind: Kind::Name };

// ─────────────────────────────── arguments ───────────────────────────────

/// The global options, as every command takes them.
pub struct Global {
    pub workspace: Option<String>,
    pub as_user: bool,
}

/// `values[i]` and `values[i + 1]` of a parse whose last two options are GLOBAL.
fn global(values: &[Option<String>]) -> Global {
    let n = values.len();
    Global { workspace: values[n - 2].clone(), as_user: values[n - 1].is_some() }
}

/// `--no-as-bot`, taken out before cli::parse (which knows no negations):
/// the rest, and whether it was there. Twice, or followed by a word yargs
/// could take as its value, is not answered here.
pub fn take_no_as_bot(args: &[String]) -> Option<(Vec<String>, bool)> {
    let mut rest = Vec::new();
    let mut seen = false;
    for (i, a) in args.iter().enumerate() {
        if a != "--no-as-bot" {
            rest.push(a.clone());
            continue;
        }
        if seen || matches!(args.get(i + 1).map(String::as_str), Some("true" | "false")) {
            return None;
        }
        seen = true;
    }
    Some((rest, seen))
}

/// `--as-bot` given (true), `--no-as-bot` given (false), or neither.
pub fn as_bot_of(flag: bool, negated: bool) -> Option<Option<bool>> {
    match (flag, negated) {
        (true, true) => None,
        (true, false) => Some(Some(true)),
        (false, true) => Some(Some(false)),
        (false, false) => Some(None),
    }
}

struct InitOpts {
    dir: String,
    prefix: Option<String>,
    channel: Option<String>,
    as_bot: Option<bool>,
    global: Global,
}

/// `init [dir] [--prefix p] [--channel c] [--as-bot | --no-as-bot]`.
fn parse_init(args: &[String]) -> Option<InitOpts> {
    let (rest, no_bot) = take_no_as_bot(args)?;
    let p = cli::parse(&rest, &[&PREFIX, &CHANNEL, &AS_BOT, &GLOBAL[0], &GLOBAL[1]], 1)?;
    Some(InitOpts {
        dir: p.positionals.first().cloned().unwrap_or_else(|| ".".into()),
        prefix: p.values[0].clone(),
        channel: p.values[1].clone(),
        as_bot: as_bot_of(p.values[2].is_some(), no_bot)?,
        global: global(&p.values),
    })
}

/// `alias ls [--json]`.
fn parse_ls(args: &[String]) -> Option<(bool, Global)> {
    let p = cli::parse(args, &[&JSON, &GLOBAL[0], &GLOBAL[1]], 0)?;
    Some((p.values[0].is_some(), global(&p.values)))
}

struct UnsetOpts {
    name: String,
    shared: bool,
    dir: Option<String>,
    global: Global,
}

/// `alias unset <name> [--shared] [--dir d]`.
fn parse_unset(args: &[String]) -> Option<UnsetOpts> {
    let p = cli::parse(args, &[&SHARED, &DIR, &GLOBAL[0], &GLOBAL[1]], 1)?;
    Some(UnsetOpts { name: p.positionals.first()?.clone(), shared: p.values[0].is_some(), dir: p.values[1].clone(), global: global(&p.values) })
}

/// `alias who <channel> <ts> [--json]`.
fn parse_who(args: &[String]) -> Option<(String, String, bool, Global)> {
    let p = cli::parse(args, &[&JSON, &GLOBAL[0], &GLOBAL[1]], 2)?;
    let [channel, ts] = <[String; 2]>::try_from(p.positionals).ok()?;
    Some((channel, ts, p.values[0].is_some(), global(&p.values)))
}

struct ImportOpts {
    tsv: String,
    channel: String,
    lane_dirs: Vec<String>,
    global: Global,
}

/// `alias import <tsv> --channel c --lane-dir <lane>=<dir> [--lane-dir …]`.
/// Each `--lane-dir` with one value: yargs would take the words after it as
/// more values of the array, so one may not follow.
fn parse_import(args: &[String]) -> Option<ImportOpts> {
    let (mut rest, mut lane_dirs) = (Vec::new(), Vec::new());
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        let (value, used) = match a.strip_prefix("--lane-dir") {
            Some("") => (args.get(i + 1)?.as_str(), 2),
            Some(v) if v.starts_with('=') => (&v[1..], 1),
            _ => {
                rest.push(args[i].clone());
                i += 1;
                continue;
            }
        };
        if value.is_empty() || value.starts_with('-') || args.get(i + used).is_some_and(|n| !n.starts_with('-')) {
            return None;
        }
        lane_dirs.push(value.to_string());
        i += used;
    }
    let p = cli::parse(&rest, &[&CHANNEL, &GLOBAL[0], &GLOBAL[1]], 1)?;
    if lane_dirs.is_empty() {
        return None;
    }
    Some(ImportOpts { tsv: p.positionals.first()?.clone(), channel: p.values[0].clone()?, lane_dirs, global: global(&p.values) })
}

// ─────────────────────────────── dispatch ───────────────────────────────

/// `slack init …`; `args` may start with `@<who>`.
pub fn run_init(args: &[String]) -> ! {
    let rest = &identity::split_who(args).1[1..];
    scope::serve(|| init(args, parse_init(rest).ok_or(Fail::HandBack)?))
}

/// `slack alias …`; `args` may start with `@<who>`.
pub fn run(args: &[String]) -> ! {
    let rest = &identity::split_who(args).1[1..];
    let sub = rest.first().map(String::as_str).unwrap_or("");
    let opts = &rest.get(1..).unwrap_or(&[]);
    scope::serve(|| match sub {
        "ls" | "list" => ls(args, sub, parse_ls(opts).ok_or(Fail::HandBack)?),
        "unset" | "rm" => unset(args, sub, parse_unset(opts).ok_or(Fail::HandBack)?),
        "who" => who(args, parse_who(opts).ok_or(Fail::HandBack)?),
        "import" => import(args, parse_import(opts).ok_or(Fail::HandBack)?),
        _ => Err(Fail::HandBack),
    })
}

// ─────────────────────────────── commands ───────────────────────────────

/// `init`: create (or complete) `<dir>/.slack-hub/`.
fn init(args: &[String], o: InitOpts) -> Result<i32, Fail> {
    let mut argv = scope::argv(&["init"], o.global.workspace.as_deref(), o.global.as_user);
    if let Some(b) = o.as_bot {
        argv["as-bot"] = b.into();
        argv["asBot"] = b.into();
    }
    let ready = scope::ready(args, &mut argv)?;
    let mut given = Obj::default();
    if let Some(p) = o.prefix {
        given.set("prefix".into(), Js::Str(p));
    }
    if let Some(c) = o.channel {
        given.set("channel".into(), Js::Str(c));
    }
    // After the middleware: `@bot` turns a given --as-bot (or --no-as-bot) on.
    if let Some(b) = argv.get("as-bot").and_then(serde_json::Value::as_bool) {
        given.set("as_bot".into(), Js::Bool(b));
    }
    let plan = scope::init_check(&ready.cfg, &o.dir, &given)?;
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
fn ls(args: &[String], sub: &str, (json, g): (bool, Global)) -> Result<i32, Fail> {
    let ready = scope::ready(args, &mut scope::argv(&["alias", sub], g.workspace.as_deref(), g.as_user))?;
    let scope = settings::find_scope(&ready.cfg)?;
    let all = settings::list_aliases(&scope)?;
    if json {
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

/// `alias unset`: remove one from settings.local.yml (or with --shared, settings.yml).
fn unset(args: &[String], sub: &str, o: UnsetOpts) -> Result<i32, Fail> {
    let ready = scope::ready(args, &mut scope::argv(&["alias", sub], o.global.workspace.as_deref(), o.global.as_user))?;
    let cfg = &ready.cfg;
    let scope = match &o.dir {
        Some(d) => settings::find_scope_at(cfg, d)?,
        None => settings::find_scope(cfg)?,
    };
    match scope::unset_alias(cfg, &scope, &o.name, o.shared) {
        Ok(scope::Unset::Removed) => {
            out::out(&format!("{} removed  [{}]", o.name, scope.dir));
            Ok(0)
        }
        Ok(scope::Unset::Absent) => {
            out::err(&format!("no alias \"{}\" in {}", o.name, scope.dir));
            Ok(2)
        }
        Ok(scope::Unset::InSettingsYml) => {
            out::err(&format!("\"{}\" is defined in {}/settings.yml: edit that file to remove it", o.name, scope.dir));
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
fn who(args: &[String], (channel, ts, json, g): (String, String, bool, Global)) -> Result<i32, Fail> {
    let ready = scope::ready(args, &mut scope::argv(&["alias", "who"], g.workspace.as_deref(), g.as_user))?;
    let scopes = scope::registered_scopes(&ready.cfg)?;
    let hits = scope::who_subscribes(&scopes, &channel, &ts)?;
    if json {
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
fn import(args: &[String], o: ImportOpts) -> Result<i32, Fail> {
    let ready = scope::ready(args, &mut scope::argv(&["alias", "import"], o.global.workspace.as_deref(), o.global.as_user))?;
    let cfg = &ready.cfg;
    // A Map: a lane given twice keeps its place and takes the later dir.
    let mut dirs: Vec<(String, String)> = Vec::new();
    for kv in &o.lane_dirs {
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
    let text = read_tsv(&o.tsv)?;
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
        let sub = Subscription { channel: o.channel.clone(), thread_ts: Some(ts.clone()), added: None, note: Some(note.clone()) };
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
    use super::*;

    fn v(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn shapes() {
        let i = parse_init(&v(&["lane", "--prefix", "[x]", "--no-as-bot", "-w", "acme"])).unwrap();
        assert_eq!((i.dir.as_str(), i.prefix.as_deref(), i.as_bot, i.global.workspace.as_deref()), ("lane", Some("[x]"), Some(false), Some("acme")));
        assert_eq!(parse_init(&v(&[])).unwrap().dir, ".");
        for bad in [&["a", "b"][..], &["--as-bot", "--no-as-bot"], &["--no-as-bot", "--no-as-bot"], &["--prefix"], &["--prefix", ""], &["--help"], &["--asBot"]] {
            assert!(parse_init(&v(bad)).is_none(), "{bad:?}");
        }
        let m = parse_import(&v(&["a.tsv", "--channel", "C1", "--lane-dir", "x=/a", "--lane-dir=y=b"])).unwrap();
        assert_eq!((m.tsv.as_str(), m.channel.as_str(), m.lane_dirs), ("a.tsv", "C1", v(&["x=/a", "y=b"])));
        for bad in [&["a.tsv", "--lane-dir", "x=/a"][..], &["a.tsv", "--channel", "C"], &["--channel", "C", "--lane-dir", "x=/a", "a.tsv"], &["a.tsv", "--channel", "C", "--lane-dir", "x", "y"]] {
            assert!(parse_import(&v(bad)).is_none(), "{bad:?}");
        }
        assert!(parse_who(&v(&["C1"])).is_none());
        assert!(parse_unset(&v(&[])).is_none());
    }
}
