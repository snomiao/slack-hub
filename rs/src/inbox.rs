//! A scope's inbox (ts/inbox.ts listInbox, markDone, overdue) and the
//! commands over it: `slack inbox ls`, `slack inbox nudge` and `slack done`
//! (ts/cli.ts 6889-6987).
//!
//! An inbox file is read as `Bun.YAML.parse` reads it (rs/src/yaml.rs); one
//! the reader cannot prove it reads alike hands the invocation back, since
//! bun might list it or skip it. `inbox nudge --eyes` is answered here only
//! when there is nothing to put 👀 on: the reaction is a POST, which waits for
//! build/rs-p3's transport. `inbox listen` (long-running) stays with the
//! JavaScript.

use crate::alias::{as_bot_of, take_no_as_bot};
use crate::cli::{self, Kind, Opt, GLOBAL};
use crate::scope::{self, Fail};
use crate::settings::{self, Scope};
use crate::yaml::{Js, Obj};
use crate::{identity, js, js_fallback, out};

/// One file of inbox/ (ts/inbox.ts Listed<InboxEntry>).
pub struct Listed {
    pub file: String,
    pub entry: Obj,
    pub mtime_ms: f64,
}

impl Listed {
    fn str(&self, key: &str) -> &str {
        self.entry.get(key).and_then(Js::as_str).unwrap_or_default()
    }

    /// `${entry[key]}`.
    fn text(&self, key: &str) -> String {
        self.entry.get(key).map_or_else(|| "undefined".into(), Js::js_string)
    }
}

/// JavaScript's truthiness of a property (absent: false).
fn truthy(v: Option<&Js>) -> bool {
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

/// ts/inbox.ts listInbox: inbox/*.yml that hold an entry (string ts, channel
/// and text), by file name, then by `Number(ts)`. A file that cannot be read
/// is skipped, as the JavaScript skips it.
pub fn list_inbox(scope: &Scope) -> Result<Vec<Listed>, Fail> {
    let dir = settings::join(&scope.dir, "inbox");
    let Ok(read) = std::fs::read_dir(&dir) else { return Ok(Vec::new()) };
    let mut names = Vec::new();
    for e in read {
        let e = e.map_err(|_| Fail::HandBack)?;
        let name = e.file_name().into_string().map_err(|_| Fail::HandBack)?;
        if name.ends_with(".yml") {
            names.push(name);
        }
    }
    js_sort(&mut names);
    let mut out = Vec::new();
    for f in names {
        let p = settings::join(&dir, &f);
        let text = match settings::read_file(&p) {
            Ok(Some(t)) => t,
            Ok(None) | Err(settings::Fail::Error(_)) => continue,
            Err(settings::Fail::HandBack) => return Err(Fail::HandBack),
        };
        let Js::Obj(entry) = settings::parse(&text)? else { continue };
        if !["ts", "channel", "text"].iter().all(|k| matches!(entry.get(k), Some(Js::Str(_)))) {
            continue;
        }
        let Some(mtime_ms) = std::fs::metadata(&p).ok().and_then(|m| scope::mtime_ms(&m)) else { continue };
        out.push(Listed { file: p, entry, mtime_ms });
    }
    // `(a, b) => Number(a.ts) - Number(b.ts)`: with a NaN in it the comparator
    // is no order, and what JavaScriptCore's sort makes of it is its own.
    let keys: Vec<f64> = out.iter().map(|i| js::string_to_number(i.str("ts"))).collect();
    if out.len() > 1 && keys.iter().any(|k| !k.is_finite()) {
        return Err(Fail::HandBack);
    }
    let mut keyed: Vec<(f64, Listed)> = keys.into_iter().zip(out).collect();
    keyed.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    Ok(keyed.into_iter().map(|(_, l)| l).collect())
}

/// ts/inbox.ts markDone: move an inbox entry to archived/, found by its
/// message ts, or by its file's path or name (with or without `.yml`).
pub fn mark_done(scope: &Scope, r: &str) -> Result<Option<String>, Fail> {
    let items = list_inbox(scope)?;
    let hit = if settings::is_ts(r) {
        items.iter().find(|i| i.str("ts") == r)
    } else {
        items.iter().find(|i| i.file == r || i.file.ends_with(&format!("/{r}")) || i.file.ends_with(&format!("/{r}.yml")))
    };
    let Some(hit) = hit else { return Ok(None) };
    let to = settings::join(&scope.dir, &format!("archived/{}", &hit.file[hit.file.rfind('/').map_or(0, |i| i + 1)..]));
    js_fallback::commit();
    std::fs::rename(&hit.file, &to).map_err(|e| scope::rename_error(&e, &hit.file, &to))?;
    Ok(Some(to))
}

// ─────────────────────────────── commands ───────────────────────────────

const JSON: Opt = Opt { names: &["--json"], kind: Kind::Flag };
const EYES: Opt = Opt { names: &["--eyes"], kind: Kind::Flag };
const AS_BOT: Opt = Opt { names: &["--as-bot"], kind: Kind::Flag };

struct NudgeOpts {
    json: bool,
    eyes: bool,
    as_bot: Option<bool>,
    workspace: Option<String>,
    as_user: bool,
}

/// `inbox nudge [--json] [--eyes] [--as-bot | --no-as-bot]`.
fn parse_nudge(args: &[String]) -> Option<NudgeOpts> {
    let (rest, no_bot) = take_no_as_bot(args)?;
    let p = cli::parse(&rest, &[&JSON, &EYES, &AS_BOT, &GLOBAL[0], &GLOBAL[1]], 0)?;
    Some(NudgeOpts { json: p.values[0].is_some(), eyes: p.values[1].is_some(), as_bot: as_bot_of(p.values[2].is_some(), no_bot)?, workspace: p.values[3].clone(), as_user: p.values[4].is_some() })
}

/// `inbox ls [--json]`: (json, workspace, as-user).
fn parse_ls(args: &[String]) -> Option<(bool, Option<String>, bool)> {
    let p = cli::parse(args, &[&JSON, &GLOBAL[0], &GLOBAL[1]], 0)?;
    Some((p.values[0].is_some(), p.values[1].clone(), p.values[2].is_some()))
}

/// `slack inbox …`; `args` may start with `@<who>`.
pub fn run(args: &[String]) -> ! {
    let rest = &identity::split_who(args).1[1..];
    let sub = rest.first().map(String::as_str).unwrap_or("");
    let opts = rest.get(1..).unwrap_or(&[]);
    scope::serve(|| match sub {
        "ls" | "list" => ls(args, sub, parse_ls(opts).ok_or(Fail::HandBack)?),
        "nudge" => nudge(args, parse_nudge(opts).ok_or(Fail::HandBack)?),
        _ => Err(Fail::HandBack),
    })
}

/// `slack done <ref..>`; `args` may start with `@<who>`.
pub fn run_done(args: &[String]) -> ! {
    let rest = &identity::split_who(args).1[1..];
    scope::serve(|| {
        let p = cli::parse(rest, &[&GLOBAL[0], &GLOBAL[1]], usize::MAX).filter(|p| !p.positionals.is_empty()).ok_or(Fail::HandBack)?;
        done(args, p.positionals, p.values[0].clone(), p.values[1].is_some())
    })
}

/// An entry's text on one line: `\`, newlines and tabs escaped.
fn one_line(s: &str) -> String {
    s.replace('\\', "\\\\").replace('\n', "\\n").replace('\t', "\\t")
}

/// `inbox ls`: what waits in the nearest scope's inbox/.
fn ls(args: &[String], sub: &str, (json, workspace, as_user): (bool, Option<String>, bool)) -> Result<i32, Fail> {
    let ready = scope::ready(args, &mut scope::argv(&["inbox", sub], workspace.as_deref(), as_user))?;
    let items = list_inbox(&settings::find_scope(&ready.cfg)?)?;
    if json {
        let list = items
            .iter()
            .map(|i| {
                let mut o = Obj::default();
                o.set("file".into(), Js::Str(i.file.clone()));
                for (k, v) in i.entry.entries() {
                    o.set(k.to_string(), v.clone());
                }
                Js::Obj(o)
            })
            .collect();
        out::out(&Js::Arr(list).to_json());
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
fn nudge(args: &[String], o: NudgeOpts) -> Result<i32, Fail> {
    let mut argv = scope::argv(&["inbox", "nudge"], o.workspace.as_deref(), o.as_user);
    if let Some(b) = o.as_bot {
        argv["as-bot"] = b.into();
        argv["asBot"] = b.into();
    }
    let ready = scope::ready(args, &mut argv)?;
    let scope = settings::find_scope(&ready.cfg)?;
    let min = settings::read_settings(&scope)?.nudge_after_min.unwrap_or(30.0);
    let now = scope::now_ms() as f64;
    let items: Vec<Listed> = list_inbox(&scope)?.into_iter().filter(|i| now - i.mtime_ms >= min * 60_000.0).collect();
    if o.eyes {
        let as_bot = match argv.get("as-bot").and_then(serde_json::Value::as_bool) {
            Some(b) => b,
            None => settings::read_settings(&scope)?.as_bot.unwrap_or(false),
        };
        let token = if as_bot { ready.bot_token.clone() } else { ready.token.clone() };
        if token.is_none() {
            out::err("Error: as_bot needs a bot token (SLACK_BOT_TOKEN)");
            return Ok(1);
        }
        // 👀 on one not nudged yet is a reactions.add POST: not here yet.
        if items.iter().any(|i| !truthy(i.entry.get("nudged_at"))) {
            return Err(Fail::HandBack);
        }
    }
    let waiting = |i: &Listed| js_round((scope::now_ms() as f64 - i.mtime_ms) / 60_000.0);
    if o.json {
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

/// `done`: move inbox entries to archived/ without replying; exit 2 when any
/// is not there.
fn done(args: &[String], refs: Vec<String>, workspace: Option<String>, as_user: bool) -> Result<i32, Fail> {
    let ready = scope::ready(args, &mut scope::argv(&["done"], workspace.as_deref(), as_user))?;
    let scope = settings::find_scope(&ready.cfg)?;
    // What each mark_done reads: every hand-back is decided before the first move.
    list_inbox(&scope)?;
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
    fn rounds_as_math_round() {
        for (x, r) in [(0.5, 1.0), (1.49, 1.0), (2.5, 3.0), (90.25, 90.0), (0.0, 0.0)] {
            assert_eq!(js_round(x), r, "{x}");
        }
    }

    #[test]
    fn names_sort_by_utf16() {
        let mut n: Vec<String> = ["b.yml", "\u{ff61}.yml", "a.yml", "\u{1F389}.yml", "B.yml"].iter().map(|s| s.to_string()).collect();
        js_sort(&mut n);
        assert_eq!(n, ["B.yml", "a.yml", "b.yml", "\u{1F389}.yml", "\u{ff61}.yml"]);
    }
}
