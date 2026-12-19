//! `slack search <query>`: ts/cli.ts cmdSearch, as dispatched by the yargs
//! command `search <query>` (with --count/-n, --json, and the global
//! -w/--workspace and --as-user).
//!
//! Every option value yargs lets through is answered as the TypeScript
//! does with it: a count that is not a whole number (or is given twice)
//! pages and slices as `searchAll` does with that number.
//! tests/parity.test.ts holds the proof, case by case.

use crate::api::{Api, Fail};
use crate::cache::Cache;
use crate::cli;
use crate::middleware::Ready;
use crate::msgfmt::Fmt;
use crate::yargs::Argv;
use crate::{js, out};
use serde_json::{Map, Value};

struct Opts {
    query: String,
    /// `argv.count` as it is (see `cli::num`).
    count: Value,
    json: bool,
}

/// The handler's arguments (`argv.query`, `argv.count`, `argv.json`); `None`
/// only for a workspace `cli::workspace` does not answer.
fn opts(argv: &Argv) -> Option<Opts> {
    cli::workspace(argv)?;
    Some(Opts {
        query: argv.str("query").unwrap_or_default().to_string(),
        count: cli::num(argv, "count"),
        json: cli::flag(argv, "json"),
    })
}

/// ts/slack.ts searchAll: pages of 100 until `max` matches (`all.length >=
/// max`, never for NaN), the last page or an empty one; the last response,
/// holding `all.slice(0, max)`. `messages` a non-empty string, a number or
/// `true` takes no property: the TypeError JavaScriptCore throws assigning one
/// in strict code.
fn search_all(api: &Api, token: &str, query: &str, max: f64, cookie: Option<&str>) -> Result<Value, Fail> {
    let mut page = 1;
    let mut all: Vec<Value> = Vec::new();
    let mut last;
    loop {
        let resp = cli::search_page(api, token, query, page, cookie)?;
        let messages = js::get(Some(&resp), "messages");
        let arr = js::array(js::get(messages, "matches")).to_vec();
        let got = arr.len();
        all.extend(arr);
        let pages = js::to_number(js::coalesce(js::get(js::get(messages, "paging"), "pages"), Some(&Value::from(1))));
        last = resp;
        if got == 0 || page as f64 >= pages || all.len() as f64 >= max {
            break;
        }
        page += 1;
    }
    cli::slice_to(&mut all, max);
    // A successful answer is always an object (`body.ok` was truthy).
    let Value::Object(obj) = &mut last else { return Ok(last) };
    if !js::truthy(obj.get("messages")) {
        obj.insert("messages".into(), Value::Object(Map::new()));
    }
    match obj.get_mut("messages") {
        Some(Value::Object(m)) => {
            m.insert("matches".into(), Value::Array(all));
        }
        // An array takes the property without showing it.
        Some(Value::Array(_)) => {}
        _ => return Err(Fail::Error("Attempted to assign to readonly property.".into())),
    }
    Ok(last)
}

/// The handler: `cmdSearch(tok(argv), argv.query, argv.count, argv.json, ck(argv))`.
pub fn run(ready: &Ready, argv: &Argv) -> ! {
    let Some(opts) = opts(argv) else { out::hand_back() };
    let count = js::to_number(Some(&opts.count));
    let (api, token) = cli::start(ready);
    let cache = Cache::new(api.cfg().home().join(".config").join("slack-cli").join("cache.json"));
    match cmd_search(&api, token, &opts.query, count, opts.json, ready.cookie.as_deref(), cache) {
        Ok(()) => out::exit(0),
        Err(e) => cli::fail_with(e),
    }
}

/// ts/cli.ts cmdSearch: every match (or the response, `json`) on stdout.
/// What it throws is the `Err` (a RateLimitError as `Fail::RateLimit`, which
/// `todo ls` retries); a bot token without a user-token profile to fall back
/// to ends the command here, as there.
pub fn cmd_search(api: &Api, token: &str, query: &str, count: f64, json: bool, cookie: Option<&str>, cache: Cache) -> Result<(), Fail> {
    let cfg = api.cfg();
    let mut search_token = token.to_string();
    let mut search_cookie = cookie.map(str::to_string);
    let resp = match search_all(api, &search_token, query, count, search_cookie.as_deref()) {
        Ok(r) => r,
        Err(Fail::HandBack) => return Err(Fail::HandBack),
        Err(e) => {
            let msg = e.message();
            if !(token.starts_with("xoxb-") && msg.contains("not_allowed_token_type")) {
                return Err(e);
            }
            let Some((name, profile)) = cfg.user_token_profile(token) else {
                out::err("Error: search requires a user token (xoxp-/xoxc-) — the active profile is a bot token (xoxb-), which Slack rejects for search.messages.\n  Add a user-token profile:  slack auth login   (or slack auth login --token <token>)\n  Then select it:            slack auth use <name>   (or pass --workspace <name>)");
                out::exit(1)
            };
            out::err(&format!("Note: search.messages needs a user token — the active profile is a bot token (xoxb-); falling back to profile \"{name}\"."));
            search_token = profile.token;
            search_cookie = profile.cookie;
            search_all(api, &search_token, query, count, search_cookie.as_deref())?
        }
    };

    if json {
        out::out(&js::stringify_pretty(&resp));
        return Ok(());
    }
    let matches: Vec<Value> = js::array(js::get(js::get(Some(&resp), "messages"), "matches")).to_vec();
    cli::check_mentions(&matches);
    let mut fmt = Fmt::new(api, cache);
    let cookie = search_cookie.as_deref();
    for m in &matches {
        let label = cli::channel_label(&mut fmt, &search_token, m, cookie);
        let line = fmt.line(&search_token, m, Some(&label), cookie);
        out::out(&line);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::opts;
    use crate::js;
    use crate::yargs::handler_argv;

    fn p(args: &[&str]) -> Option<(String, String, bool, Option<String>)> {
        let argv = handler_argv(&[&["search"], args].concat())?;
        opts(&argv).map(|o| (o.query, js::to_string(Some(&o.count)), o.json, argv.str("workspace").map(str::to_string)))
    }

    #[test]
    fn values() {
        let some = |q: &str, n: &str, json: bool, w: Option<&str>| Some((q.to_string(), n.to_string(), json, w.map(str::to_string)));
        assert_eq!(p(&["q"]), some("q", "100", false, None));
        assert_eq!(p(&["q", "-n", "5", "--json", "-w", "acme"]), some("q", "5", true, Some("acme")));
        assert_eq!(p(&["--count=0", "--workspace=x", "q", "--as-user"]), some("q", "0", false, Some("x")));
        assert_eq!(p(&[""]), some("", "100", false, None));
        assert_eq!(p(&["q", "-n10", "--json", "--json"]), some("q", "10", true, None));
        assert_eq!(p(&["q", "--count", "010", "--no-json"]), some("q", "10", false, None));
        assert_eq!(p(&["-5"]), some("-5", "100", false, None));
        // Whatever number yargs makes of it, as the TypeScript gets it.
        assert_eq!(p(&["q", "--count", "1.5"]), some("q", "1.5", false, None));
        assert_eq!(p(&["q", "--count", "-1"]), some("q", "-1", false, None));
        assert_eq!(p(&["q", "--count", "5", "-n", "6"]), some("q", "5,6", false, None));
        // -w as `if (argv.workspace)` reads it: empty is none, twice is "a,b".
        assert_eq!(p(&["q", "-w", ""]), some("q", "100", false, None));
        assert_eq!(p(&["q", "-w", "a", "-w", "b"]), some("q", "100", false, Some("a,b")));
    }

    // NaN and ±Infinity as yargs.rs gives a handler them: their `String()`.
    #[test]
    fn non_finite_counts() {
        for (given, want) in [("NaN", f64::NAN), ("Infinity", f64::INFINITY), ("-Infinity", f64::NEG_INFINITY)] {
            let mut argv = handler_argv(&["search", "q"]).unwrap();
            argv.0.insert("count".into(), serde_json::Value::String(given.into()));
            let n = js::to_number(Some(&opts(&argv).unwrap().count));
            assert!(n == want || (n.is_nan() && want.is_nan()), "{given}");
        }
    }
}
