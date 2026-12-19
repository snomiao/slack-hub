//! `slack thread <target> <ts>`: ts/cli.ts cmdThread, in every format (text,
//! `--format jsonl`/`--json`, `--format tsv`) and with `--since`. The target
//! goes through resolveChannel (rs/src/resolve.rs: ids, `#name`, `@name`,
//! `@me`, a bare or `@` user id as the DM, permalinks), the ts through
//! parseInputTs (a Slack ts, or the ISO stamp `read` prints). `read <alias>`
//! of a thread comes here too ([`cmd_thread`]).
use crate::api::{Api, Fail};
use crate::cache::Cache;
use crate::cli;
use crate::conversations::{records, replies, whole_thread};
use crate::middleware::Ready;
use crate::msgfmt::Fmt;
use crate::yargs::Argv;
use crate::{gate, js, out, resolve, target, writers};
use serde_json::Value;

/// cmdThread's `format`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Format {
    Text,
    Jsonl,
    Tsv,
}

#[derive(Debug)]
struct Opts {
    target: String,
    ts: String,
    /// `String(argv.limit)`.
    limit: String,
    format: Format,
    /// `argv.since`: a string, or the array of one given twice.
    since: Option<Value>,
}

/// `cmdThread(tok(argv), argv.target, argv.ts, argv.limit, argv.json ?
/// "jsonl" : argv.format, ck(argv), argv.since)`; the array of a --format
/// given twice is neither "jsonl" nor "tsv", so text. `None` only for a
/// workspace `cli::workspace` does not answer.
fn opts(argv: &Argv) -> Option<Opts> {
    cli::workspace(argv)?;
    let format = if cli::flag(argv, "json") {
        Format::Jsonl
    } else {
        match argv.str("format") {
            Some("jsonl") => Format::Jsonl,
            Some("tsv") => Format::Tsv,
            _ => Format::Text,
        }
    };
    Some(Opts {
        target: argv.str("target").unwrap_or_default().to_string(),
        ts: argv.str("ts").unwrap_or_default().to_string(),
        limit: js::to_string(Some(&cli::num(argv, "limit"))),
        format,
        since: argv.get("since").filter(|v| !v.is_null()).cloned(),
    })
}

/// `Number(parseInputTs(since))` for `--since`, or what JavaScriptCore throws
/// on the way for the array of a --since given twice: `iso.match` in
/// isoToSlackTs when its `String()` looks like an ISO stamp, else
/// `s.replace` in stripTerminalControls, while the error is worded.
fn since_after(since: &Value) -> Result<f64, Fail> {
    let s = match since {
        Value::String(s) => s,
        other => {
            let text = js::to_string(Some(other));
            let iso = text.len() >= 11 && text.as_bytes()[..10].iter().enumerate().all(|(i, b)| if i == 4 || i == 7 { *b == b'-' } else { b.is_ascii_digit() }) && text.as_bytes()[10] == b'T';
            return Err(if iso {
                cli::not_a_function("iso.match", r"iso.match(/^(\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2})\.(\d{6})$/)")
            } else {
                cli::not_a_function("s.replace", r#"s.replace(/\x1b\[[0-9;:?]*[ -/]*[@-~]/g, "")"#)
            });
        }
    };
    // The same ts forms the thread argument takes; anything else would
    // compare as NaN and drop every reply.
    let after = js::string_to_number(&target::parse_input_ts(s).map_err(Fail::Error)?);
    if !after.is_finite() {
        return Err(Fail::Error(format!("--since needs a message ts (1700000000.000100) or ISO stamp (got {})", gate::strip_terminal_controls(s))));
    }
    Ok(after)
}

/// ts/cli.ts cmdThread: the lines, worked out before any is printed.
/// `limit` (as `String()` writes it) is used only when one page is read
/// (text and jsonl without `since`).
#[allow(clippy::too_many_arguments)] // cmdThread's own parameters
pub fn cmd_thread(api: &Api, token: &str, target: &str, ts: &str, limit: &str, format: Format, cookie: Option<&str>, since: Option<&Value>) -> Result<Vec<String>, Fail> {
    let channel = resolve::resolve_channel(api, token, target, cookie)?;
    let ts = target::parse_input_ts(ts).map_err(Fail::Error)?;
    let mut msgs = if since.is_some() || format == Format::Tsv {
        whole_thread(api, token, &channel, &ts, cookie)?
    } else {
        records(&replies(api, token, &channel, &ts, limit, cookie)?)
    };
    if let Some(since) = since {
        let after = since_after(since)?;
        msgs.retain(|m| js::to_number(js::get(Some(m), "ts")) > after);
    }
    match format {
        Format::Tsv => Ok(msgs.iter().map(writers::tsv_line).collect()),
        Format::Jsonl => Ok(msgs.iter().map(|m| js::stringify(&writers::slim_msg(m))).collect()),
        Format::Text => {
            cli::check_mentions(&msgs);
            let mut fmt = Fmt::new(api, Cache::new(api.cfg().home().join(".config/slack-cli/cache.json")));
            Ok(msgs.iter().map(|m| fmt.line(token, m, None, cookie)).collect())
        }
    }
}

/// The handler.
pub fn run(ready: &Ready, argv: &Argv) -> ! {
    let Some(o) = opts(argv) else { out::hand_back() };
    cli::serve(ready, |api, token, cookie| cmd_thread(api, token, &o.target, &o.ts, &o.limit, o.format, cookie, o.since.as_ref()))
}

#[cfg(test)]
mod tests {
    use super::{opts, Format};
    use crate::yargs::handler_argv;
    use serde_json::json;

    #[test]
    fn values() {
        let p = |a: &[&str]| handler_argv(&[&["thread"], a].concat()).and_then(|argv| opts(&argv));
        let o = p(&["#C00000001", "1700000000.000100", "-n", "5", "-w", "acme"]).unwrap();
        assert_eq!((o.target.as_str(), o.ts.as_str(), o.limit.as_str(), o.format, o.since), ("#C00000001", "1700000000.000100", "5", Format::Text, None));
        assert_eq!(p(&["#general", "2026-05-11T06:01:04.000100", "--limit=050"]).unwrap().limit, "50");
        assert_eq!(p(&["@alice", "x", "-n5"]).unwrap().limit, "5");
        assert_eq!(p(&["C1", "1.2", "-n", "1.5"]).unwrap().limit, "1.5");
        assert_eq!(p(&["C1", "1.2", "-n", "1", "-n", "2"]).unwrap().limit, "1,2");
        assert_eq!(p(&["C1", "1.2", "--json", "--format", "tsv"]).unwrap().format, Format::Jsonl);
        assert_eq!(p(&["C1", "1.2", "--format", "tsv"]).unwrap().format, Format::Tsv);
        assert_eq!(p(&["C1", "1.2", "--format", "text", "--format", "tsv"]).unwrap().format, Format::Text);
        assert_eq!(p(&["C1", "1.2", "--since", "0"]).unwrap().since, Some(json!("0")));
        assert_eq!(p(&["C1", "1.2", "--since", "a", "--since", "b"]).unwrap().since, Some(json!(["a", "b"])));
    }
}
