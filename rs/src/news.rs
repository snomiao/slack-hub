//! `slack news`: ts/cli.ts cmdNews, as dispatched by the yargs command `news`
//! (with --limit/-l, and the global -w/--workspace and --as-user).
//!
//! The first page of search.messages for `to:me`, cut to --limit, grouped by
//! local day (ts/format.ts dayLabel), each group oldest first, each match one
//! message line. Only the argument shapes and the time zones implemented here
//! run natively; tests/parity.test.ts holds the proof.

use crate::api::Api;
use crate::cache::Cache;
use crate::cli;
use crate::config::HandBack;
use crate::msgfmt::Fmt;
use crate::middleware::Ready;
use crate::yargs::Argv;
use crate::{js, out, tz};
use serde_json::Value;


/// ts/format.ts dayLabel.
fn day_label(epoch_sec: f64) -> Result<String, HandBack> {
    const DAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    // dateKey: the local calendar day.
    let day = |t: Option<tz::LocalTime>| t.map(|t| (t.year, t.month0, t.day));
    let now = tz::now_ms();
    let key = tz::local_time(epoch_sec * 1000.0)?;
    let today = day(tz::local_time(now)?);
    let yesterday = day(tz::local_time(now - 86_400_000.0)?);
    Ok(match key {
        None => "Invalid Date, Invalid Date NaN".to_string(),
        Some(k) if day(Some(k)) == today => "Today".to_string(),
        Some(k) if day(Some(k)) == yesterday => "Yesterday".to_string(),
        Some(k) => format!("{}, {} {:02}", DAYS[k.weekday as usize], MONTHS[k.month0 as usize], k.day),
    })
}

/// The handler: `cmdNews(tok(argv), argv.limit)`.
pub fn run(ready: &Ready, argv: &Argv) -> ! {
    let (Some(limit), Some(_)) = (cli::count(argv, "limit"), cli::workspace(argv)) else { out::hand_back() };
    let cfg = &ready.cfg;
    cfg.prepare_cli_token(ready.workspace.as_deref());
    cli::hand_back_on(tz::check_local_clock(cfg));
    let Some(token) = ready.token.clone() else { out::hand_back() };
    let api = match Api::new(cfg) {
        Ok(a) => a,
        Err(_) => out::hand_back(),
    };
    // cmdNews passes no session cookie: a desktop token gets resolveCookie()'s,
    // without --workspace.
    let resp = match cli::search_page(&api, &token, "to:me", 1, None) {
        Ok(r) => r,
        Err(crate::api::Fail::HandBack) => out::hand_back(),
        Err(e) => cli::fail(&e.message()),
    };
    let matches: Vec<Value> = js::array(js::get(js::get(Some(&resp), "messages"), "matches")).iter().take(limit).cloned().collect();
    cli::check_mentions(&matches);
    // Grouped by day before anything is printed, as cmdNews does.
    let mut groups: Vec<(String, Vec<&Value>)> = Vec::new();
    for m in &matches {
        let label = cli::hand_back_on(day_label(js::to_number(js::coalesce(js::get(Some(m), "ts"), Some(&Value::from(0))))));
        match groups.last_mut() {
            Some((l, ms)) if *l == label => ms.push(m),
            _ => groups.push((label, vec![m])),
        }
    }
    let mut fmt = Fmt::new(&api, Cache::new(cfg.home().join(".config").join("slack-cli").join("cache.json")));
    for (gi, (label, msgs)) in groups.iter().enumerate() {
        if gi > 0 {
            out::out("");
        }
        out::out(&format!("  {label}"));
        out::out("  ----------------------------");
        for m in msgs.iter().rev() {
            let ch = cli::channel_label(&mut fmt, &token, m, None);
            let line = fmt.line(&token, m, Some(&ch), None);
            out::out(&line);
        }
    }
    out::exit(0)
}
