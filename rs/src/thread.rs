//! `slack thread <target> <ts>` in text mode: ts/cli.ts cmdThread. The
//! target goes through resolveChannel (rs/src/resolve.rs: ids, `#name`,
//! `@name`, `@me`, a bare or `@` user id as the DM, permalinks), the ts
//! through parseInputTs (a Slack ts, or the ISO stamp `read` prints).
//! `--format`, `--json` and `--since` stay with the TypeScript until their
//! own parity cases exist.
use crate::api::{Api, Fail};
use crate::cache::Cache;
use crate::cli;
use crate::middleware::Ready;
use crate::msgfmt::Fmt;
use crate::yargs::Argv;
use crate::{js, newlines, out, resolve, target};

struct Opts {
    target: String,
    ts: String,
    limit: String,
}

/// `cmdThread(tok(argv), argv.target, argv.ts, argv.limit, format, ck(argv),
/// argv.since)` in text format, with a limit that is a whole number; `None`
/// hands it back.
fn opts(argv: &Argv) -> Option<Opts> {
    cli::workspace(argv)?;
    if cli::boolean(argv, "json")? || argv.str("format")? != "text" || argv.has("since") {
        return None;
    }
    Some(Opts {
        target: argv.str("target")?.to_string(),
        ts: argv.str("ts")?.to_string(),
        // `limit` goes into the query string as String(limit) does.
        limit: cli::count(argv, "limit")?.to_string(),
    })
}

/// cmdThread for the text format: the lines, worked out before any is printed.
fn answer(api: &Api, token: &str, cookie: Option<&str>, o: &Opts) -> Result<Vec<String>, Fail> {
    let channel = resolve::resolve_channel(api, token, &o.target, cookie)?;
    let ts = target::parse_input_ts(&o.ts).map_err(Fail::Error)?;
    let mut resp = api.get(token, "conversations.replies", &[("channel", channel.as_str()), ("ts", ts.as_str()), ("limit", o.limit.as_str())], cookie)?;
    newlines::repair_messages(&mut resp).map_err(|_| Fail::HandBack)?;
    // cmdThread maps non-object array entries through asRecord, yielding {}.
    let messages: Vec<_> = js::array(js::get(Some(&resp), "messages")).iter().map(|m| if m.is_object() { m.clone() } else { serde_json::json!({}) }).collect();
    cli::check_mentions(&messages);
    let mut fmt = Fmt::new(api, Cache::new(api.cfg().home().join(".config/slack-cli/cache.json")));
    Ok(messages.iter().map(|m| fmt.line(token, m, None, cookie)).collect())
}

/// The handler.
pub fn run(ready: &Ready, argv: &Argv) -> ! {
    let Some(o) = opts(argv) else { out::hand_back() };
    cli::serve(ready, |api, token, cookie| answer(api, token, cookie, &o))
}

#[cfg(test)]
mod tests {
    use super::opts;
    use crate::yargs::handler_argv;

    #[test]
    fn values() {
        let p = |a: &[&str]| handler_argv(&[&["thread"], a].concat()).and_then(|argv| opts(&argv));
        let o = p(&["#C00000001", "1700000000.000100", "-n", "5", "-w", "acme"]).unwrap();
        assert_eq!((o.target.as_str(), o.ts.as_str(), o.limit.as_str()), ("#C00000001", "1700000000.000100", "5"));
        assert_eq!(p(&["#general", "2026-05-11T06:01:04.000100", "--limit=050"]).unwrap().limit, "50");
        assert_eq!(p(&["@alice", "x", "-n5"]).unwrap().limit, "5");
        for bad in [&["C00000001", "1700000000.000100", "--json"][..], &["C00000001", "1700000000.000100", "--since", "0"],
            &["C00000001", "1700000000.000100", "--format", "tsv"], &["C00000001", "1700000000.000100", "-n", "1.5"]] {
            assert!(p(bad).is_none(), "{bad:?}");
        }
    }
}
