//! A scope's inbox (ts/inbox.ts listInbox, markDone, overdue) and the
//! commands over it: `slack inbox ls`, `slack inbox nudge` and `slack done`
//! (ts/cli.ts 6889-6987).
//!
//! An inbox file is read as `Bun.YAML.parse` reads it (rs/src/yaml.rs, bun's
//! parser); one that cannot be read or parsed is skipped, as listDir skips
//! it. `inbox nudge --eyes` puts 👀 on what waits and records `nudged_at`
//! (markNudged). `inbox listen` polls inbox/ every 500 ms until its
//! --timeout, printing each new entry once. Each command is a
//! `Native::Handler`. `deliver` is ts/inbox.ts's, for `slack stream --inbox`:
//! it returns its errors, never a hand-back of its own.

use crate::alias::truthy as arg;
use crate::api::{self, Api};
use crate::middleware::Ready;
use crate::scope::{self, Fail};
use crate::settings::{self, Scope};
use crate::yaml::{self, Js, Obj};
use crate::yargs::Argv;
use crate::{gate, js, nodepath, out, realtime};
use serde_json::{json, Value};

/// One file of inbox/ (ts/inbox.ts Listed<InboxEntry>).
pub struct Listed {
    pub file: String,
    pub entry: Obj,
    pub mtime_ms: f64,
}

impl Listed {
    pub fn str(&self, key: &str) -> &str {
        self.entry.get(key).and_then(Js::as_str).unwrap_or_default()
    }

    /// `${entry[key]}`.
    pub fn text(&self, key: &str) -> String {
        self.entry.get(key).map_or_else(|| "undefined".into(), Js::js_string)
    }
}

/// JavaScript's truthiness of a property (absent: false).
pub fn truthy(v: Option<&Js>) -> bool {
    match v {
        None | Some(Js::Null) => false,
        Some(Js::Bool(b)) => *b,
        Some(Js::Num(n)) => *n != 0.0 && !n.is_nan(),
        Some(Js::Str(s)) => !s.is_empty(),
        Some(Js::Arr(_) | Js::Obj(_)) => true,
    }
}

/// `names.sort()`: by UTF-16 code units.
fn js_sort(names: &mut [String]) {
    names.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
}

/// ts/inbox.ts listDir: the `*.yml` files of `dir` that hold an entry (an
/// object with a string under each of `keys`), by file name. A file that
/// cannot be read or parsed, or holds no entry, is skipped, as the
/// JavaScript skips it (a name that is not UTF-8 is as readdirSync spells it,
/// U+FFFD for what is not, and then is not there to read).
pub fn list_dir(dir: &str, keys: &[&str]) -> Result<Vec<Listed>, Fail> {
    let Ok(read) = std::fs::read_dir(dir) else { return Ok(Vec::new()) };
    let mut names = Vec::new();
    for e in read.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if name.ends_with(".yml") {
            names.push(name);
        }
    }
    js_sort(&mut names);
    let mut out = Vec::new();
    for f in names {
        let p = settings::join(dir, &f);
        let Ok(Some(text)) = settings::read_file(&p) else { continue };
        let Ok(Js::Obj(entry)) = settings::parse(&text) else { continue };
        if !keys.iter().all(|k| matches!(entry.get(k), Some(Js::Str(_)))) {
            continue;
        }
        let Some(mtime_ms) = std::fs::metadata(&p).ok().and_then(|m| scope::mtime_ms(&m)) else { continue };
        out.push(Listed { file: p, entry, mtime_ms });
    }
    Ok(out)
}

/// `basename(file)` of a listed file's path (`join(dir, name)`): its name,
/// which its archived/ (or sent/) copy is given. On Windows
/// `path.win32.basename`, which also ends at a `\`.
pub fn base_name(path: &str) -> String {
    base_name_as(path, nodepath::WIN)
}

fn base_name_as(path: &str, win: bool) -> String {
    if win {
        return nodepath::basename(path);
    }
    path[path.rfind('/').map_or(0, |i| i + 1)..].to_string()
}

/// ts/inbox.ts markDone's match by name: the file's path ends with
/// `<sep><r>` or `<sep><r>.yml` (`path.sep`: `\` on Windows).
fn names(file: &str, r: &str, win: bool) -> bool {
    let sep = if win { '\\' } else { '/' };
    file == r || file.ends_with(&format!("{sep}{r}")) || file.ends_with(&format!("{sep}{r}.yml"))
}

/// ts/inbox.ts listInbox: inbox/*.yml that hold an entry (string ts, channel
/// and text), by file name, then by `Number(ts)`.
pub fn list_inbox(scope: &Scope) -> Result<Vec<Listed>, Fail> {
    let out = list_dir(&settings::join(&scope.dir, "inbox"), &["ts", "channel", "text"])?;
    let mut keyed: Vec<(f64, Listed)> = out.into_iter().map(|i| (js::string_to_number(i.str("ts")), i)).collect();
    sort_by_ts(&mut keyed);
    Ok(keyed.into_iter().map(|(_, l)| l).collect())
}

/// `(a, b) => Number(a.ts) - Number(b.ts)`, a stable sort. With a ts that is
/// no number (NaN) the comparator is no order, and where JavaScriptCore's
/// sort puts such an entry is its own: here those come last, in the order of
/// their names (Rust-only).
fn sort_by_ts<T>(keyed: &mut [(f64, T)]) {
    // `Infinity - Infinity` is NaN too: equal infinities are kept in order.
    keyed.sort_by(|a, b| match (a.0.is_nan(), b.0.is_nan()) {
        (false, false) => a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal),
        (x, y) => x.cmp(&y),
    });
}

/// ts/inbox.ts markDone: move an inbox entry to archived/, found by its
/// message ts, or by its file's path or name (with or without `.yml`).
pub fn mark_done(scope: &Scope, r: &str) -> Result<Option<String>, Fail> {
    mark_done_ref(scope, &Js::Str(r.to_string()))
}

/// markDone with a ref of any type (an outbox entry's `in_reply_to`): the
/// regex and the file names see `String(ref)`; a ts matches only a string.
pub fn mark_done_ref(scope: &Scope, given: &Js) -> Result<Option<String>, Fail> {
    let items = list_inbox(scope)?;
    let text = given.js_string();
    let r = text.as_str();
    let hit = if settings::is_ts(r) {
        // `i.entry.ts === ref`: entries' ts are strings.
        items.iter().find(|i| matches!(given, Js::Str(_)) && i.str("ts") == r)
    } else {
        items.iter().find(|i| names(&i.file, r, nodepath::WIN))
    };
    let Some(hit) = hit else { return Ok(None) };
    let to = settings::join(&settings::join(&scope.dir, "archived"), &base_name(&hit.file));
    std::fs::rename(&hit.file, &to).map_err(|e| scope::rename_error(&e, &hit.file, &to))?;
    Ok(Some(to))
}

/// ts/inbox.ts markNudged: the entry rewritten with `nudged_at`, its file's
/// mtime (when it arrived, which `overdue` waits from) put back.
pub fn mark_nudged(item: &mut Listed, now: &str) -> Result<(), Fail> {
    item.entry.set("nudged_at".into(), Js::Str(now.to_string()));
    scope::atomic_write(&item.file, &format!("{}\n", yaml::stringify(&Js::Obj(item.entry.clone()))))?;
    // `new Date(item.mtimeMs)`: whole milliseconds.
    let t = std::time::UNIX_EPOCH + std::time::Duration::from_millis(item.mtime_ms.max(0.0).floor() as u64);
    let mut open = std::fs::OpenOptions::new();
    open.read(true);
    // Windows sets a file's times through a handle that may write its
    // attributes (FILE_WRITE_ATTRIBUTES), as libuv's utime opens it.
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        open.read(false).access_mode(0x0100);
    }
    open.open(&item.file)
        .and_then(|f| f.set_times(std::fs::FileTimes::new().set_accessed(t).set_modified(t)))
        .map_err(|e| scope::fs_error(&e, "utime", &item.file))
}

/// What a stream hands over (ts/inbox.ts Incoming): its match, and the
/// attachment count.
pub struct Incoming<'a> {
    pub channel_id: &'a str,
    pub channel_name: &'a Js,
    pub ts: &'a str,
    pub thread_ts: Option<&'a str>,
    pub user_id: &'a str,
    pub user_name: &'a Js,
    pub text: &'a str,
    pub permalink: &'a str,
    pub files: usize,
}

/// ts/inbox.ts writeInbox: the entry, redacted (`known` values too), unless
/// inbox/ or archived/ has it already.
fn write_inbox(scope: &Scope, m: &Incoming, alias: &str, now: &str, known: &[&str]) -> Result<bool, Fail> {
    let name = format!("{}-{}.yml", m.channel_id, m.ts);
    let inbox = settings::join(&scope.dir, &format!("inbox/{name}"));
    if std::path::Path::new(&inbox).exists() || std::path::Path::new(&settings::join(&scope.dir, &format!("archived/{name}"))).exists() {
        return Ok(false);
    }
    let r = crate::redact::redact(m.text, known);
    let mut e = Obj::default();
    e.set("ts".into(), Js::Str(m.ts.into()));
    e.set("channel".into(), Js::Str(m.channel_id.into()));
    e.set("channel_name".into(), m.channel_name.clone());
    if let Some(t) = m.thread_ts {
        e.set("thread_ts".into(), Js::Str(t.into()));
    }
    e.set("user".into(), Js::Str(m.user_id.into()));
    e.set("user_name".into(), m.user_name.clone());
    e.set("text".into(), Js::Str(r.text));
    if m.files > 0 {
        e.set("files".into(), Js::Num(m.files as f64));
    }
    e.set("permalink".into(), Js::Str(m.permalink.into()));
    e.set("alias".into(), Js::Str(alias.into()));
    e.set("received_at".into(), Js::Str(now.into()));
    if !r.kinds.is_empty() {
        e.set("redacted".into(), Js::Arr(r.kinds.into_iter().map(Js::Str).collect()));
    }
    scope::atomic_write(&inbox, &format!("{}\n", yaml::stringify(&Js::Obj(e))))?;
    Ok(true)
}

/// ts/inbox.ts deliver: `m` into the inbox/ of every registered scope that
/// subscribes its thread (one file per scope); a new top-level message in a
/// channel a scope's settings.yml `auto_subscribe`s, and nobody subscribes,
/// is subscribed there first (`t-<ts>`). The scope dirs written to; a
/// failure is the error the JavaScript would throw (stream --inbox reports
/// it).
pub fn deliver(cfg: &crate::config::Config, m: &Incoming, now: &str, known: &[&str]) -> Result<Vec<String>, Fail> {
    let scopes = scope::registered_scopes(cfg)?;
    let root = m.thread_ts.unwrap_or(m.ts);
    let mut subs = scope::who_subscribes(&scopes, m.channel_id, root)?;
    if subs.is_empty() && m.thread_ts.is_none() {
        for s in &scopes {
            if !settings::read_settings(s)?.auto_subscribe.is_some_and(|a| a.iter().any(|c| c == m.channel_id)) {
                continue;
            }
            let sub = settings::Subscription { channel: m.channel_id.into(), thread_ts: Some(m.ts.into()), added: None, note: Some("auto: new top-level message".into()) };
            scope::set_alias(cfg, s, &format!("t-{}", m.ts), &sub, true, true)?;
        }
        subs = scope::who_subscribes(&scopes, m.channel_id, root)?;
    }
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for a in subs {
        if !seen.insert(a.scope.dir.clone()) {
            continue;
        }
        if write_inbox(&a.scope, m, &a.name, now, known)? {
            out.push(a.scope.dir.clone());
        }
    }
    Ok(out)
}

// ─────────────────────────────── commands ───────────────────────────────

pub fn ls(ready: &Ready, argv: &Argv) -> ! {
    scope::serve(|| cmd_ls(ready, argv))
}

pub fn nudge(ready: &Ready, argv: &Argv) -> ! {
    scope::serve(|| cmd_nudge(ready, argv))
}

pub fn done(ready: &Ready, argv: &Argv) -> ! {
    scope::serve(|| cmd_done(ready, argv))
}

pub fn listen(ready: &Ready, argv: &Argv) -> ! {
    scope::serve(|| cmd_listen(ready, argv))
}

/// `JSON.stringify({ file: i.file, ...i.entry })`.
fn with_file(i: &Listed) -> Js {
    let mut o = Obj::default();
    o.set("file".into(), Js::Str(i.file.clone()));
    for (k, v) in i.entry.entries() {
        o.set(k.to_string(), v.clone());
    }
    Js::Obj(o)
}

/// An entry's text on one line: `\`, newlines and tabs escaped.
fn one_line(s: &str) -> String {
    s.replace('\\', "\\\\").replace('\n', "\\n").replace('\t', "\\t")
}

/// `inbox ls`: what waits in the nearest scope's inbox/.
fn cmd_ls(ready: &Ready, argv: &Argv) -> Result<i32, Fail> {
    let items = list_inbox(&settings::find_scope(&ready.cfg)?)?;
    if arg(argv, "json") {
        out::out(&Js::Arr(items.iter().map(with_file).collect()).to_json());
        return Ok(0);
    }
    for i in &items {
        let who = match i.entry.get("user_name") {
            None | Some(Js::Null) => i.text("user"),
            Some(v) => v.js_string(),
        };
        let files = if truthy(i.entry.get("files")) { format!("\t[files: {}]", i.text("files")) } else { String::new() };
        out::out(&format!("{}\t{who}\t{}\t{}{files}", i.str("ts"), i.text("alias"), one_line(i.str("text"))));
    }
    Ok(0)
}

/// `Math.round(x)`.
fn js_round(x: f64) -> f64 {
    let f = x.floor();
    if x - f >= 0.5 {
        f + 1.0
    } else {
        f
    }
}

/// `inbox nudge`: what has waited longer than settings' nudge_after_min
/// (default 30) by its file's mtime; exit 1 when anything has.
fn cmd_nudge(ready: &Ready, argv: &Argv) -> Result<i32, Fail> {
    let scope = settings::find_scope(&ready.cfg)?;
    let min = settings::read_settings(&scope)?.nudge_after_min.unwrap_or(30.0);
    let now = scope::now_ms() as f64;
    let mut items: Vec<Listed> = list_inbox(&scope)?.into_iter().filter(|i| now - i.mtime_ms >= min * 60_000.0).collect();
    if arg(argv, "eyes") {
        // `argv["as-bot"] ?? settings.as_bot ?? false`, as the middleware left it.
        let as_bot = match argv.get("as-bot") {
            None | Some(Value::Null) => settings::read_settings(&scope)?.as_bot.unwrap_or(false),
            given => js::truthy(given),
        };
        let token = if as_bot {
            ready.bot_token.clone()
        } else {
            ready.tok();
            ready.token.clone()
        };
        let Some(token) = token else {
            out::err("Error: as_bot needs a bot token (SLACK_BOT_TOKEN)");
            return Ok(1);
        };
        let cookie = if as_bot { None } else { ready.cookie.clone() };
        let api = Api::new(&ready.cfg).map_err(|_| Fail::HandBack)?;
        for i in items.iter_mut().filter(|i| !truthy(i.entry.get("nudged_at"))) {
            out::commit_write("reactions.add");
            match api.reaction_add(&token, i.str("channel"), &json!(i.str("ts")), "eyes", cookie.as_deref()) {
                Ok(_) => {}
                // What only the JavaScript's runtime would put in words.
                Err(api::Fail::HandBack) => return Err(Fail::HandBack),
                Err(e) if e.message().contains("already_reacted") => {}
                Err(e) => {
                    out::err(&format!("⚠ {}:{}: could not add 👀: {}", i.str("channel"), i.str("ts"), gate::friendly_slack_error(&e.message())));
                    continue;
                }
            }
            mark_nudged(i, &scope::now_iso())?;
        }
    }
    let waiting = |i: &Listed| js_round((scope::now_ms() as f64 - i.mtime_ms) / 60_000.0);
    if arg(argv, "json") {
        let list = items
            .iter()
            .map(|i| {
                let mut e = Obj::default();
                e.set("file".into(), Js::Str(i.file.clone()));
                e.set("ts".into(), Js::Str(i.str("ts").into()));
                e.set("channel".into(), Js::Str(i.str("channel").into()));
                if let Some(p) = i.entry.get("permalink") {
                    e.set("permalink".into(), p.clone());
                }
                e.set("waiting_min".into(), Js::Num(waiting(i)));
                if let Some(n) = i.entry.get("nudged_at").filter(|n| truthy(Some(n))) {
                    e.set("nudged_at".into(), n.clone());
                }
                Js::Obj(e)
            })
            .collect();
        out::out(&Js::Arr(list).to_json());
    } else {
        for i in &items {
            let eyes = if truthy(i.entry.get("nudged_at")) { "\t👀" } else { "" };
            out::out(&format!("{}\t{} min\t{}{eyes}", i.str("ts"), js::num_to_string(waiting(i)), i.text("permalink")));
        }
    }
    Ok(if items.is_empty() { 0 } else { 1 })
}

/// `inbox listen`: each entry of inbox/ once, as JSON, the pending ones first
/// (unless --new-only), then each one that arrives, until --timeout seconds
/// have passed; filtered by --thread (its root), --alias and --from.
fn cmd_listen(ready: &Ready, argv: &Argv) -> Result<i32, Fail> {
    let scope = settings::find_scope(&ready.cfg)?;
    // `!argv.thread || root === argv.thread`: a filter is `None` when not
    // truthy; one given twice (an array, equal to no string) lets nothing by.
    let filter = |key: &str| -> Option<Option<String>> {
        match argv.get(key) {
            v if !js::truthy(v) => None,
            Some(Value::String(s)) => Some(Some(s.clone())),
            Some(Value::Number(n)) => Some(Some(js::to_string(Some(&Value::Number(n.clone()))))),
            _ => Some(None),
        }
    };
    let (thread, alias) = (filter("thread"), filter("alias"));
    // `argv.from?.length ? new Set(argv.from.map(String)) : undefined`.
    let from: Option<Vec<String>> = match argv.get("from") {
        Some(Value::Array(a)) if !a.is_empty() => Some(a.iter().map(|v| js::to_string(Some(v))).collect()),
        _ => None,
    };
    // `argv.timeout * 1000`: NaN or Infinity keep it listening for good.
    let timeout = js::to_number(argv.get("timeout"));
    let is = |v: Option<&Js>, want: &Option<String>| matches!((v, want), (Some(Js::Str(s)), Some(w)) if s == w);
    let wanted = |e: &Obj| {
        let root = match e.get("thread_ts") {
            None | Some(Js::Null) => e.get("ts"),
            t => t,
        };
        thread.as_ref().is_none_or(|t| is(root, t))
            && alias.as_ref().is_none_or(|a| is(e.get("alias"), a))
            && from.as_ref().is_none_or(|f| f.iter().any(|u| is(e.get("user"), &Some(u.clone()))))
    };
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    if arg(argv, "new-only") {
        seen.extend(list_inbox(&scope)?.into_iter().map(|i| i.file));
    }
    let until = realtime::now_ms() + timeout * 1000.0;
    loop {
        for i in list_inbox(&scope)? {
            if !seen.insert(i.file.clone()) {
                continue;
            }
            if wanted(&i.entry) {
                out::out(&with_file(&i).to_json());
            }
        }
        let now = realtime::now_ms();
        if now >= until {
            return Ok(0);
        }
        // Files land by rename, so a short poll is enough.
        // `Math.min(500, Math.max(0, until - Date.now()))`: NaN stays NaN.
        let left = until - now;
        let delay = if left.is_nan() { f64::NAN } else { 500f64.min(0f64.max(left)) };
        std::thread::sleep(std::time::Duration::from_millis(realtime::timer_ms(delay) as u64));
    }
}

/// `done`: move inbox entries to archived/ without replying; exit 2 when any
/// is not there.
fn cmd_done(ready: &Ready, argv: &Argv) -> Result<i32, Fail> {
    // `argv.ref as string[]` (yargs gives strings for the `<ref..>` it demands).
    let refs: Vec<String> = match argv.get("ref") {
        Some(Value::Array(a)) => a.iter().map(|v| js::to_string(Some(v))).collect(),
        v => vec![js::to_string(v)],
    };
    let scope = settings::find_scope(&ready.cfg)?;
    let mut missing = 0;
    for r in &refs {
        match mark_done(&scope, r)? {
            Some(to) => out::out(&format!("archived {to}")),
            None => {
                out::err(&format!("not in {}/inbox: {r}", scope.dir));
                missing += 1;
            }
        }
    }
    Ok(if missing > 0 { 2 } else { 0 })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sorts_numbers_first_and_stable() {
        let mut k = vec![(f64::NAN, 'a'), (2.0, 'b'), (1.0, 'c'), (f64::NAN, 'd'), (f64::INFINITY, 'e'), (1.0, 'f')];
        sort_by_ts(&mut k);
        assert_eq!(k.iter().map(|x| x.1).collect::<String>(), "cfbead");
    }

    #[test]
    fn rounds_as_math_round() {
        for (x, r) in [(0.5, 1.0), (1.49, 1.0), (2.5, 3.0), (90.25, 90.0), (0.0, 0.0)] {
            assert_eq!(js_round(x), r, "{x}");
        }
    }

    /// `done <name>` and the archived/ (or sent/) copy, as ts/inbox.ts finds
    /// and names them: by `path.sep` and `path.basename`.
    #[test]
    fn listed_files_by_name() {
        let posix = "/w/.slack-hub/inbox/C00000001-1700000000.000100.yml";
        let win = "C:\\w\\.slack-hub\\inbox\\C00000001-1700000000.000100.yml";
        assert_eq!(base_name_as(posix, false), "C00000001-1700000000.000100.yml");
        assert_eq!(base_name_as(win, true), "C00000001-1700000000.000100.yml");
        assert_eq!(base_name_as("\\\\srv\\shr\\.slack-hub\\outbox\\a.yml", true), "a.yml");
        for r in ["C00000001-1700000000.000100", "C00000001-1700000000.000100.yml", "inbox/C00000001-1700000000.000100.yml", posix] {
            assert!(names(posix, r, false), "{r}");
        }
        for r in ["C00000001-1700000000.000100", "inbox\\C00000001-1700000000.000100.yml", win] {
            assert!(names(win, r, true), "{r}");
        }
        assert!(!names(win, "inbox/C00000001-1700000000.000100.yml", true));
        assert!(!names(posix, "00000001-1700000000.000100", false));
    }

    #[test]
    fn names_sort_by_utf16() {
        let mut n: Vec<String> = ["b.yml", "\u{ff61}.yml", "a.yml", "\u{1F389}.yml", "B.yml"].iter().map(|s| s.to_string()).collect();
        js_sort(&mut n);
        assert_eq!(n, ["B.yml", "a.yml", "b.yml", "\u{1F389}.yml", "\u{ff61}.yml"]);
    }
}
