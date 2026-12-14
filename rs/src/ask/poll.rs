//! `slack poll`/`vote`: the yargs handler, cmdPoll (post a ballot with its
//! pills seeded in order) and cmdPollResults (`--results` counts it,
//! `--close` freezes the tally into the message).

use super::model::{apply_invalid_notice, ask_resolve_lang, Copies, Lang, ASK_KEYCAPS};
use super::poll_model::{poll_build_closed_text, poll_build_text, poll_flatten, poll_format_tallies, poll_parse_message, poll_tally, PollParsed, POLL_CLOSED_MARKER, POLL_MARKER, POLL_MAX_CHOICES, POLL_SUBMIT_MARKER};
use super::post::{last_line, last_message};
use super::wait::locate;
use super::{code_matches, code_of, die, encode_broadcasts, hand_back_on, keycap_names, seed_reactions_in_order, slack, text_of, truthy_text, Ctx, SelfLookup};
use crate::api::{Api, Fail};
use crate::attribution::{attribution_enabled, attribution_metadata, capture_attribution, hub_env};
use crate::cache::{Cache, Lookups};
use crate::gate::{self, strip_terminal_controls};
use crate::locales::Packs;
use crate::mentions::{self, Encoded};
use crate::middleware::Ready;
use crate::send::{get_permalink, Code, Stop};
use crate::sentlog::{record_sent, RecordSent};
use crate::yargs::Argv;
use crate::{escapes, js, out, resolve, target, urlguard};
use serde_json::{json, Value};

/// POLL_EXIT_ERROR.
const EXIT_ERROR: i32 = 3;

/// PollArgs.
struct PollArgs {
    target: String,
    question: String,
    choices: Vec<String>,
    body: Option<String>,
    multi: bool,
    until: Option<String>,
    code: Option<Code>,
    channel_id: Option<String>,
    user_id: Option<String>,
    as_bot: bool,
    cookie: Option<String>,
    mention_token: String,
    mention_cookie: Option<String>,
    allow_url_adjacent: bool,
}

/// pollResultsCommand.
fn results_command(shown: &str) -> String {
    format!("slack poll --results='{shown}'")
}

/// cmdPoll.
fn cmd_poll(c: &Ctx, token: &str, a: &PollArgs) -> Result<(), Stop> {
    let place = match target::parse_target_thread(c.cfg, &a.target, false)? {
        Ok(p) => p,
        Err(m) => return Err(Stop::Error(m)),
    };
    let r#ref = place.r#ref.clone();
    let thread_ts = place.ts.clone().filter(|t| !t.is_empty());
    let cookie = a.cookie.as_deref();
    let mut me = SelfLookup::default();
    let channel_id = if let Some(ch) = &a.channel_id {
        ch.clone()
    } else if let Some(u) = &a.user_id {
        resolve::open_dm(c.api, token, u, cookie)?
    } else {
        resolve::resolve_channel(c.api, token, &r#ref, cookie)?
    };
    let self_id = me.get(c.api, token, cookie)?.map(|s| s.user_id).unwrap_or_default();
    let counterpart = gate::im_counterpart(c.api, token, &channel_id, cookie);
    if !a.as_bot && !self_id.is_empty() && counterpart.as_deref() == Some(self_id.as_str()) {
        out::err(&format!(
            "Warning: \"{t}\" is a DM to yourself — Slack will NOT notify you of your own message.\n  To reach yourself with a notification, post as the bot:  slack poll '{t}' '...' --as-bot",
            t = a.target
        ));
    }

    let (q_text, _) = encode_broadcasts(&escapes::unescape_arg(&a.question));
    let (b_text, _) = encode_broadcasts(&escapes::unescape_arg(a.body.as_deref().unwrap_or("")));
    let mention_cookie = a.mention_cookie.as_deref();
    let q_rep = mentions::encode_mentions_detailed(c.api, &a.mention_token, &q_text, Some(&channel_id), mention_cookie)?;
    let b_rep = if b_text.is_empty() {
        Encoded { text: String::new(), resolved: Vec::new(), unresolved: Vec::new() }
    } else {
        mentions::encode_mentions_detailed(c.api, &a.mention_token, &b_text, Some(&channel_id), mention_cookie)?
    };
    let unresolved: Vec<_> = q_rep.unresolved.iter().chain(&b_rep.unresolved).cloned().collect();
    for line in mentions::mention_warnings(&unresolved) {
        out::err(&format!("⚠ {}", strip_terminal_controls(&line)));
    }
    let question = q_rep.text;
    let body = b_rep.text;

    let choices: Vec<String> = a.choices.iter().map(|x| escapes::unescape_arg(x)).collect();
    let until = a.until.clone().unwrap_or_default();
    let message = poll_build_text(c.copies, &question, &body, &choices, a.multi, a.multi, &until, &[]).map_err(Stop::Error)?;
    let mut warn = |m: &str| out::err(m);
    urlguard::guard_url_boundaries(&message, a.allow_url_adjacent, &mut warn, &urlguard::ALL_SIDES, true).map_err(Stop::Error)?;

    let (last_text, last_user) = last_message(c, token, &channel_id, cookie)?;
    let s = me.get(c.api, token, cookie)?;
    let mut lookups = Lookups::new(Cache::new(c.cfg.home().join(".config").join("slack-cli").join("cache.json")));
    let recipient_tz = gate::recipient_tz(c.api, &mut lookups, token, &channel_id, cookie);
    let self_user = s.as_ref().map(|s| s.user_id.clone()).unwrap_or_default();
    let code = gate::safety_code(&[&channel_id, thread_ts.as_deref().unwrap_or(""), &last_text, &message, &self_user]);
    if !code_matches(a.code.as_ref(), &code) {
        let dest = gate::dest_label(c.api, token, &channel_id, &r#ref, cookie);
        let mut lines: Vec<String> = vec!["--- Last message in channel ------------------".into(), format!("  {last_user}: {}", last_line(&last_text))];
        lines.push("--- Ballot (seeded as reactions) -------------".into());
        lines.extend(choices.iter().enumerate().map(|(i, x)| format!("  {} {}", ASK_KEYCAPS[i].1, poll_flatten(x))));
        lines.push("--- Posting ----------------------------------".into());
        lines.push(gate::from_line(s.as_ref(), a.as_bot, None));
        lines.push(format!("  → {dest}{}", if thread_ts.is_some() { " — THREAD REPLY" } else { " — NEW top-level message" }));
        lines.push(format!("  Question: {question}"));
        let rule = if a.multi { "any number of votes per person (--multi), counted once they press ☑️" } else { "one vote per person" };
        let closes = if until.is_empty() { String::new() } else { format!(" — closes {until}") };
        lines.push(format!("  Rule:     {rule}{closes}"));
        lines.push("  Note:     your own votes are not counted (the pills are seeds you added, so they can't be told apart)".into());
        // As on the ask gate (choices only), in the language the card's text is written in.
        let mut content: Vec<&str> = vec![&question, &body];
        content.extend(choices.iter().map(String::as_str));
        let sys = super::post::system_locale(c);
        let lang = ask_resolve_lang(None, hub_env(c.cfg, "LANG"), &[], &content, sys.as_deref()).map_or(Lang::En, |(l, _)| l);
        let pronouns = super::pronoun::lines(c.copies.of(lang), &choices).map_err(|_| Stop::HandBack)?;
        lines.extend(pronouns.iter().map(|l| strip_terminal_controls(l)));
        lines.push("--------------------------------────────────".into());
        let clock = gate::clock_line(c.cfg, crate::quiet::now_ms(), recipient_tz.as_deref())?;
        gate::require_code(a.code.as_ref().map(|c| c.text.as_str()), &code, &lines, clock.as_deref());
    }

    let attribution = attribution_enabled(c.cfg).then(|| capture_attribution(c.cfg));
    let metadata = attribution.as_ref().map(|at| attribution_metadata("poll", at));
    let ts_v = slack::send_plain(c.api, token, &channel_id, &message, thread_ts.as_deref(), cookie, metadata)?;
    let ts = js::to_string(Some(&ts_v));
    let mut names = vec![POLL_MARKER];
    names.extend(keycap_names(choices.len()));
    if a.multi {
        names.push(POLL_SUBMIT_MARKER);
    }
    seed_reactions_in_order(
        c.cfg,
        &names,
        |name| slack::reaction_add(c.api, token, &channel_id, &ts_v, name, cookie),
        |name, why| {
            if name == POLL_MARKER {
                out::err(&format!("  (could not add marker {name}: {why})"));
            } else {
                out::err(&format!("  (could not add reaction {name}: {why})"));
            }
        },
    );
    let permalink = match get_permalink(c.api, token, &channel_id, &ts, cookie) {
        Ok(p) => p,
        Err(Fail::HandBack) => out::hand_back(),
        Err(_) => json!(""),
    };
    let permalink_s = js::to_string(Some(&permalink));
    let shown = if js::truthy(Some(&permalink)) { permalink_s.clone() } else { format!("{channel_id}:{ts}") };
    out::err(&format!("✓ Posted: {shown}"));
    if let Some(at) = &attribution {
        record_sent(
            c.cfg,
            &RecordSent {
                kind: "poll",
                team: s.as_ref().map(|s| s.team.as_str()),
                channel: &channel_id,
                target: Some(&a.target),
                ts: &ts,
                thread_ts: thread_ts.as_deref(),
                permalink: Some(&permalink_s),
                text: &message,
                as_bot: a.as_bot,
                attribution: at,
            },
        );
    }
    out::out(&results_command(&shown));
    out::err(&format!("  To close:  slack poll --close='{shown}'{}", if a.as_bot { " --as-bot" } else { "" }));
    Ok(())
}

/// What cmdPollResults is given.
struct ResultsArgs {
    link: String,
    close: bool,
    cookie: Option<String>,
    names: bool,
    /// `--noNotify` (yargs refuses `--no-notify` itself: it reads as the
    /// negation of an unknown `--notify`).
    no_notify: bool,
    record_voters: bool,
    write_token: Option<String>,
}

/// cmdPollResults.
fn cmd_poll_results(c: &Ctx, token: &str, a: &ResultsArgs) -> Result<(), Stop> {
    let cookie = a.cookie.as_deref();
    let Some((channel_id, ts, thread_ts)) = locate(&a.link) else {
        die(&format!("Error: --results/--close needs the permalink of a poll (or 'C…:1700000000.000100').\n  Got: {}", strip_terminal_controls(&a.link)), EXIT_ERROR);
    };
    let Some(msg) = super::wait::fetch_at(c, token, &channel_id, &ts, thread_ts.as_deref(), cookie)? else {
        die(&format!("Error: message not found: {}", strip_terminal_controls(&a.link)), EXIT_ERROR);
    };
    let text = gate::string(Some(&msg), "text").unwrap_or("").to_string();
    let parsed = match poll_parse_message(c.copies, &text) {
        PollParsed::Other => die(&format!("Error: this is not a `slack poll` poll (don't know how to count its votes).\n  {}", strip_terminal_controls(&a.link)), EXIT_ERROR),
        PollParsed::Closed { question, tallies } => {
            out::err(&format!("✓ Poll closed: {}", strip_terminal_controls(&question)));
            for line in poll_format_tallies(&tallies) {
                out::out(&line);
            }
            return Ok(());
        }
        PollParsed::Open(p) => p,
    };
    let exclude: Vec<String> = gate::string(Some(&msg), "user").filter(|u| !u.is_empty()).map(str::to_string).into_iter().collect();
    let reactions = slack::reactions_get(c.api, token, &channel_id, &ts, cookie)?;
    let counted = poll_tally(&parsed.choices, &reactions, &exclude, parsed.multi, parsed.submit);
    let closes = if parsed.deadline.is_empty() { String::new() } else { format!(" (closes {})", parsed.deadline) };
    out::err(&format!("{}{closes}", strip_terminal_controls(&parsed.question)));
    for line in poll_format_tallies(&counted.tallies) {
        out::out(&line);
    }
    let total: f64 = counted.tallies.iter().map(|t| t.count).sum();
    out::err(&format!("  {} vote(s) total{}", js::num_to_string(total), if parsed.multi { " (multiple choice)" } else { "" }));
    if a.names {
        for (i, voters) in counted.voters.iter().enumerate() {
            if voters.is_empty() {
                continue;
            }
            let names: Vec<String> = voters.iter().map(|u| format!("@{}", strip_terminal_controls(&gate::user_name(c.api, token, u, cookie)))).collect();
            out::err(&format!("  {} {}", ASK_KEYCAPS[i].1, names.join(", ")));
        }
    }
    let (write_token, write_cookie) = match &a.write_token {
        Some(w) => (w.as_str(), None),
        None => (token, cookie),
    };
    let wanted = if parsed.multi { Vec::new() } else { counted.ambiguous.clone() };
    let next_text = apply_invalid_notice(c.copies, &text, &wanted, Lang::Ja);
    let ts_v = json!(ts);
    if next_text != text && !a.no_notify {
        if let Err(e) = slack::edit_plain(c.api, write_token, &channel_id, &ts_v, &next_text, write_cookie) {
            out::err(&format!(
                "  (could not add the notice to the poll text: {})\n   Only the poster can rewrite a message — if the bot posted the poll, add --as-bot.",
                slack::message(e)
            ));
        }
    }
    if !counted.ambiguous.is_empty() {
        let names: Vec<String> = counted.ambiguous.iter().map(|u| format!("@{}", strip_terminal_controls(&gate::user_name(c.api, token, u, cookie)))).collect();
        out::err(&format!("⚠ One vote per person, but some people pressed several (invalid votes): {}", names.join(", ")));
    }
    if let Some(unsubmitted) = counted.unsubmitted.as_ref().filter(|u| !u.is_empty()) {
        let names: Vec<String> = unsubmitted.iter().map(|u| format!("@{}", strip_terminal_controls(&gate::user_name(c.api, token, u, cookie)))).collect();
        out::err(&format!("⚠ Pressed choices but not ☑️ yet (not counted): {}", names.join(", ")));
    }
    if !a.close {
        return Ok(());
    }
    slack::edit_plain(c.api, write_token, &channel_id, &ts_v, &poll_build_closed_text(&parsed.question, &counted.tallies, a.record_voters.then_some(counted.voters.as_slice())), write_cookie)?;
    if slack::reaction_add(c.api, write_token, &channel_id, &ts_v, POLL_CLOSED_MARKER, write_cookie).is_ok()
        && slack::reaction_remove(c.api, write_token, &channel_id, &ts_v, POLL_MARKER, write_cookie).is_ok()
        && parsed.submit
    {
        let _ = slack::reaction_remove(c.api, write_token, &channel_id, &ts_v, POLL_SUBMIT_MARKER, write_cookie);
    }
    out::err(&format!("✓ Closed the poll: {}", strip_terminal_controls(&a.link)));
    Ok(())
}

/// The handler of `slack poll`/`vote`.
pub fn run(ready: &Ready, argv: &Argv) -> ! {
    let flag = |k: &str| js::truthy(argv.get(k));
    let cfg = &ready.cfg;
    let Ok(api) = Api::new(cfg) else { out::hand_back() };
    let packs = hand_back_on(Packs::new(cfg));
    let copies = hand_back_on(Copies::load(&packs));
    let c = Ctx { api: &api, cfg, copies: &copies };
    let Some(user_token) = ready.token.clone() else { out::hand_back() };
    let user_cookie = ready.cookie.clone().filter(|c| !c.is_empty());
    let fail = |e: Stop| -> ! { super::fail(e, EXIT_ERROR) };
    let bot_or_exit = || -> String { ready.bot_token.clone().unwrap_or_else(|| super::no_bot_token(EXIT_ERROR)) };
    let target = hand_back_on(text_of(argv.get("target")));
    let question = hand_back_on(text_of(argv.get("question")));
    let choices: Vec<String> = match argv.get("choices") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(a)) => a.iter().map(|v| js::to_string(Some(v))).collect(),
        Some(_) => out::hand_back(),
    };
    let read_link = if flag("close") {
        js::to_string(argv.get("close"))
    } else if flag("results") {
        js::to_string(argv.get("results"))
    } else {
        String::new()
    };
    if flag("results") && flag("close") {
        die("Error: pass --results or --close, not both (--close counts as well).", EXIT_ERROR);
    }
    let given = |v: &Option<String>| v.as_deref().is_some_and(|s| !s.is_empty());
    if !read_link.is_empty() {
        if given(&target) || given(&question) || !choices.is_empty() {
            die("Error: --results/--close reads an existing poll — do not also pass a target/question/choices.", EXIT_ERROR);
        }
        ready.tok();
        let a = ResultsArgs {
            link: read_link,
            close: flag("close"),
            cookie: user_cookie.clone(),
            names: flag("names"),
            no_notify: flag("no-notify"),
            record_voters: flag("record-voters"),
            write_token: flag("as-bot").then(bot_or_exit),
        };
        match cmd_poll_results(&c, &user_token, &a) {
            Ok(()) => out::exit(0),
            Err(e) => fail(e),
        }
    }
    let Some(target) = target.filter(|t| !t.is_empty()) else { die("Error: target is required (or use --results <permalink> to count a poll)", EXIT_ERROR) };
    let question = js::trim(question.as_deref().unwrap_or("")).to_string();
    if question.is_empty() {
        die("Error: question is empty", EXIT_ERROR);
    }
    let choices: Vec<String> = choices.iter().map(|s| js::trim(s).to_string()).filter(|s| !s.is_empty()).collect();
    if choices.len() < 2 || choices.len() > POLL_MAX_CHOICES {
        die(&format!("Error: poll needs 2..{POLL_MAX_CHOICES} choices (got {}). For a free-text question use `slack ask`.", choices.len()), EXIT_ERROR);
    }
    let mut a = PollArgs {
        target: target.clone(),
        question,
        choices,
        body: hand_back_on(truthy_text(argv.get("body"))),
        multi: flag("multi"),
        until: flag("until").then(|| js::to_string(argv.get("until"))),
        code: code_of(argv.get("code")),
        channel_id: hand_back_on(truthy_text(argv.get("channel-id"))),
        user_id: hand_back_on(truthy_text(argv.get("user-id"))),
        as_bot: false,
        cookie: None,
        mention_token: String::new(),
        mention_cookie: None,
        allow_url_adjacent: flag("allow-url-adjacent"),
    };
    let poll_token = if flag("as-bot") {
        let bot = bot_or_exit();
        if a.channel_id.is_none() && a.user_id.is_none() && target.starts_with('@') {
            match resolve::resolve_user_id(&api, &bot, &target, None) {
                Ok(u) => a.user_id = Some(u),
                Err(Fail::HandBack) => out::hand_back(),
                Err(e) => die(&format!("Error: could not resolve {target} to a user for the bot DM.\n  {}\n  Tip: pass --user-id <Uxxxx> to skip the lookup.", e.message()), EXIT_ERROR),
            }
        }
        a.mention_token = bot.clone();
        a.as_bot = true;
        bot
    } else {
        ready.tok();
        a.mention_token = user_token.clone();
        a.cookie = user_cookie.clone();
        a.mention_cookie = user_cookie.clone();
        user_token.clone()
    };
    match cmd_poll(&c, &poll_token, &a) {
        Ok(()) => out::exit(0),
        Err(e) => fail(e),
    }
}
