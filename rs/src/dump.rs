//! `slack dump`: ts/cli.ts cmdDump. Every channel you are in (not DMs),
//! optionally those whose name holds `--filter`, newest first; for each, the
//! messages of the last `--days` days among its last `--limit`, oldest first,
//! one line each in local time; the count on stderr. A channel whose history
//! cannot be read is skipped with a line on stderr. No cookie is passed: a
//! desktop token gets resolveCookie()'s.
//!
//! tests/parity/read.test.ts holds the proof.

use crate::api::{Api, Fail};
use crate::cache::Cache;
use crate::channel::{list_conversations, record, sort_desc_by_number};
use crate::cli;
use crate::conversations::{history, records};
use crate::middleware::Ready;
use crate::msgfmt::{self, Fmt};
use crate::yargs::Argv;
use crate::{js, out, resolve, tz};
use serde_json::Value;

struct Opts {
    /// `argv.days`, `argv.limit` as they are (see `cli::num`).
    days: Value,
    limit: Value,
    /// `argv.filter`: a string, or the array of one given twice.
    filter: Option<Value>,
}

/// `cmdDump(tok(argv), argv.days, argv.limit, argv.filter)`; `None` only for
/// a workspace `cli::workspace` does not answer.
fn opts(argv: &Argv) -> Option<Opts> {
    cli::workspace(argv)?;
    Some(Opts { days: cli::num(argv, "days"), limit: cli::num(argv, "limit"), filter: argv.get("filter").filter(|v| !v.is_null()).cloned() })
}

/// ts/format.ts formatYmdHm: `YYYY-MM-DD HH:MM` in local time.
fn format_ymd_hm(epoch_sec: f64) -> String {
    match cli::local_time(epoch_sec * 1000.0) {
        None => "NaN-NaN-NaN NaN:NaN".into(),
        Some(t) => format!("{}-{:02}-{:02} {:02}:{:02}", t.year, t.month0 + 1, t.day, t.hour, t.minute),
    }
}

/// `Number(m.ts ?? 0)`.
fn ts_num(m: &Value) -> f64 {
    js::to_number(js::coalesce(js::get(Some(m), "ts"), Some(&Value::from(0))))
}

/// The handler.
pub fn run(ready: &Ready, argv: &Argv) -> ! {
    let Some(o) = opts(argv) else { out::hand_back() };
    cli::hand_back_on(tz::check_local_clock(&ready.cfg));
    cli::serve_as_it_goes(ready, |api, token, _cookie| cmd_dump(api, token, &o))
}

/// ts/cli.ts cmdDump.
fn cmd_dump(api: &Api, token: &str, o: &Opts) -> Result<(), Fail> {
    let cutoff = (tz::now_ms() / 1000.0).floor() - js::to_number(Some(&o.days)) * 86_400.0;
    // `if (!filter)`, then `filter.toLowerCase()` for each channel: the
    // array of a --filter given twice has no such method.
    let filter: Option<Result<String, ()>> = match &o.filter {
        Some(Value::String(f)) if !f.is_empty() => Some(Ok(resolve::lower(f)?)),
        Some(v) if js::truthy(Some(v)) => Some(Err(())),
        _ => None,
    };
    let mut channels = Vec::new();
    for c in list_conversations(api, token, None)?.iter().map(record) {
        let is = |k: &str| js::get(Some(&c), k) == Some(&Value::Bool(true));
        if !is("is_member") || is("is_im") || is("is_mpim") {
            continue;
        }
        if let Some(f) = &filter {
            let Ok(f) = f else { return Err(cli::not_a_function("filter.toLowerCase", "filter.toLowerCase()")) };
            let name = match js::get(Some(&c), "name") {
                Some(Value::String(n)) => n.as_str(),
                _ => "",
            };
            if !resolve::lower_name(name)?.includes(f).ok_or(Fail::HandBack)? {
                continue;
            }
        }
        channels.push(c);
    }
    sort_desc_by_number(&mut channels, |c| js::to_number(js::coalesce(js::get(Some(c), "updated"), Some(&Value::from(0)))));
    let limit = js::to_string(Some(&o.limit));
    let mut fmt = Fmt::new(api, Cache::new(api.cfg().home().join(".config/slack-cli/cache.json")));
    let (mut total, mut active) = (0usize, 0usize);
    for ch in &channels {
        let ch = Some(ch);
        let id = js::to_string(js::coalesce(js::get(ch, "id"), Some(&Value::String(String::new()))));
        let name = match js::get(ch, "name") {
            Some(Value::String(n)) => n.clone(),
            _ => id.clone(),
        };
        let hist = match history(api, token, &id, &limit, None) {
            Ok(h) => h,
            Err(Fail::HandBack) => return Err(Fail::HandBack),
            Err(e) => {
                out::err(&format!("  SKIP #{name}: {}", e.message()));
                continue;
            }
        };
        let msgs: Vec<Value> = records(&hist).into_iter().filter(|m| js::get(Some(m), "subtype").is_none_or(Value::is_null) && ts_num(m) >= cutoff).collect();
        if msgs.is_empty() {
            continue;
        }
        active += 1;
        total += msgs.len();
        out::out_held(&format!("## #{name} ({} msgs)\n", msgs.len()));
        for m in msgs.iter().rev() {
            let who = fmt.display_user(token, m);
            let raw = js::get(Some(m), "text").and_then(Value::as_str).unwrap_or("");
            // Passed on from rs/src/msgfmt.rs, which answers every id.
            if !msgfmt::mentions_safe(raw) {
                return Err(Fail::HandBack);
            }
            let resolved = msgfmt::resolve_date_markup(&fmt.resolve_mentions(token, raw, None));
            let oneline = resolved.split('\n').collect::<Vec<_>>().join(" ↵ ");
            let stamp = format_ymd_hm(ts_num(m));
            out::out_held(&format!("[{stamp}] {who}: {oneline}"));
        }
        out::out_held("");
    }
    out::err(&format!("Dumped {total} messages across {active} channels (cutoff: {}d)", js::to_string(Some(&o.days))));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::opts;
    use crate::js;
    use crate::yargs::handler_argv;
    use serde_json::json;

    #[test]
    fn values() {
        let p = |a: &[&str]| handler_argv(&[&["dump"], a].concat()).and_then(|argv| opts(&argv));
        let s = |v: &serde_json::Value| js::to_string(Some(v));
        let o = p(&[]).unwrap();
        assert_eq!((s(&o.days), s(&o.limit), o.filter), ("7".into(), "200".into(), None));
        let o = p(&["-d", "1.5", "-l", "3", "-f", "Gen"]).unwrap();
        assert_eq!((s(&o.days), s(&o.limit), o.filter), ("1.5".into(), "3".into(), Some(json!("Gen"))));
        assert_eq!(s(&p(&["-d", "1", "--days", "2"]).unwrap().days), "1,2");
        assert_eq!(p(&["-f", "a", "-f", "b"]).unwrap().filter, Some(json!(["a", "b"])));
    }
}
