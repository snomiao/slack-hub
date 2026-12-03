//! `slack thread <target> <ts>` in text mode: ts/cli.ts cmdThread. The
//! target goes through resolveChannel (rs/src/resolve.rs: ids, `#name`,
//! `@name`, `@me`, `U…`, permalinks), the ts through parseInputTs (a Slack ts,
//! or the ISO stamp `read` prints). `--format`, `--json` and `--since` stay
//! with the TypeScript until their own parity cases exist.
use crate::api::{Api, Fail};
use crate::cache::Cache;
use crate::cli::{self, Kind, Opt, GLOBAL};
use crate::msgfmt::Fmt;
use crate::{identity, js, newlines, out, resolve, target};

const LIMIT: Opt = Opt { names: &["--limit", "-n"], kind: Kind::Number };

struct Opts {
    target: String,
    ts: String,
    limit: String,
    workspace: Option<String>,
}

fn parse(args: &[String]) -> Option<Opts> {
    let p = cli::parse(args, &[&LIMIT, &GLOBAL[0], &GLOBAL[1]], 2)?;
    if p.positionals.len() != 2 {
        return None;
    }
    let mut pos = p.positionals.into_iter();
    Some(Opts {
        target: pos.next()?,
        ts: pos.next()?,
        limit: p.values[0].clone().unwrap_or_else(|| "100".into()),
        workspace: p.values[1].clone(),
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

/// `args`: the arguments, `@who` included.
pub fn run(args: &[String]) -> ! {
    let Some(o) = parse(&identity::split_who(args).1[1..]) else { out::hand_back() };
    cli::serve(args, &["thread"], o.workspace.as_deref(), |api, token, cookie| answer(api, token, cookie, &o))
}

#[cfg(test)]
mod tests {
    use super::parse;
    #[test]
    fn supported_shapes() {
        let p = |a: &[&str]| parse(&a.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        let o = p(&["#C00000001", "1700000000.000100", "-n", "5", "-w", "acme"]).unwrap();
        assert_eq!((o.target.as_str(), o.ts.as_str(), o.limit.as_str(), o.workspace.as_deref()),
            ("#C00000001", "1700000000.000100", "5", Some("acme")));
        assert_eq!(p(&["#general", "2026-05-11T06:01:04.000100"]).unwrap().target, "#general");
        for bad in [&[][..], &["#general"], &["a", "b", "c"],
            &["C00000001", "1700000000.000100", "--json"], &["C00000001", "1700000000.000100", "--since", "0"],
            &["C00000001", "1700000000.000100", "--format", "text"], &["C00000001", "1700000000.000100", "-n5"]] {
            assert!(p(bad).is_none(), "{bad:?}");
        }
    }
}
