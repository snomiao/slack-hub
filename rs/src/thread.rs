//! Native text-mode thread reads by channel ID. Unsupported target/argument
//! forms stay with TypeScript until their own parity cases are implemented.
use crate::api::{Api, Fail};
use crate::cache::Cache;
use crate::cli::{self, Kind, Opt, GLOBAL};
use crate::config::Config;
use crate::msgfmt::Fmt;
use crate::{js, newlines, out};

const LIMIT: Opt = Opt { names: &["--limit", "-n"], kind: Kind::Number };

struct Opts {
    channel: String,
    ts: String,
    limit: String,
    workspace: Option<String>,
}

fn parse(args: &[String]) -> Option<Opts> {
    let p = cli::parse(args, &[&LIMIT, &GLOBAL[0], &GLOBAL[1]], 2)?;
    if p.positionals.len() != 2 { return None; }
    let target = &p.positionals[0];
    let channel = target.strip_prefix('#').unwrap_or(target);
    if channel.len() < 9 || !matches!(channel.as_bytes()[0], b'C' | b'D' | b'G')
        || !channel.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit()) {
        return None;
    }
    let ts = &p.positionals[1];
    let (secs, micros) = ts.split_once('.')?;
    if secs.len() != 10 || micros.len() != 6 || !secs.bytes().chain(micros.bytes()).all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some(Opts {
        channel: channel.to_string(), ts: ts.clone(),
        limit: p.values[0].clone().unwrap_or_else(|| "100".into()),
        workspace: p.values[1].clone(),
    })
}

pub fn run(args: &[String]) -> ! {
    let Some(opts) = parse(&args[1..]) else { out::hand_back() };
    let cfg = cli::hand_back_on(Config::load(opts.workspace.as_deref()));
    let token = match cli::hand_back_on(cfg.resolve_token(opts.workspace.as_deref())) {
        Ok(t) => t,
        Err(message) => cli::fail(&message),
    };
    let cookie = cfg.resolve_cookie(opts.workspace.as_deref());
    let api = match Api::new(&cfg) { Ok(a) => a, Err(_) => out::hand_back() };
    let mut resp = match api.get(&token, "conversations.replies", &[
        ("channel", opts.channel.as_str()), ("ts", opts.ts.as_str()), ("limit", opts.limit.as_str()),
    ], cookie.as_deref()) {
        Ok(r) => r,
        Err(Fail::HandBack) => out::hand_back(),
        Err(e) => cli::fail(&e.message()),
    };
    cli::hand_back_on(newlines::repair_messages(&mut resp));
    // cmdThread maps non-object array entries through asRecord, yielding {}.
    let messages: Vec<_> = js::array(js::get(Some(&resp), "messages")).iter().map(|m| {
        if m.is_object() { m.clone() } else { serde_json::json!({}) }
    }).collect();
    cli::check_mentions(&messages);
    let mut fmt = Fmt::new(&api, Cache::new(cfg.home().join(".config/slack-cli/cache.json")));
    for m in &messages {
        out::out(&fmt.line(&token, m, None, cookie.as_deref()));
    }
    out::exit(0)
}

#[cfg(test)]
mod tests {
    use super::parse;
    #[test]
    fn supported_shapes() {
        let p = |a: &[&str]| parse(&a.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        let o = p(&["#C00000001", "1700000000.000100", "-n", "5", "-w", "acme"]).unwrap();
        assert_eq!((o.channel.as_str(), o.ts.as_str(), o.limit.as_str(), o.workspace.as_deref()),
            ("C00000001", "1700000000.000100", "5", Some("acme")));
        for bad in [&[][..], &["#general", "1700000000.000100"], &["C00000001", "bad"],
            &["C00000001", "1700000000.000100", "--json"], &["C00000001", "1700000000.000100", "--since", "0"]] {
            assert!(p(bad).is_none(), "{bad:?}");
        }
    }
}
