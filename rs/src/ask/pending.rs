//! `slack ask --pending [--since 7d] [--channel …] [--json] [--undelivered]
//! [--push]`: ts/cli.ts cmdAskPending, askFindIdentity and askRowTokens.
//!
//! The questions this machine asked (its sent log) that somebody answered
//! and nobody collected, grouped by the session that asked, with whether
//! that agent still runs. Each open question gets one read-only look through
//! the poller `--wait` uses; 429s are never waited out (a throttled pass
//! says how many it skipped). With `--push` the answers go to their askers
//! (push.rs).
//!
//! Everything a pass prints comes after its last read, so until then it can
//! still hand the invocation back. The sent-log marks a push pass makes while
//! reading (an identity found, a question found settled) are kept until the
//! reads are done and applied, in their order, just before the pushes.

use super::model::{ask_explain_reject, ask_flatten, ask_seed_marker, AskParsed, ASK_MARKER};
use super::push;
use super::wait::{fetch_at, look, read_back, WaitCtx};
use super::{die, next_cursor, resume_command, self_identity, Ctx, Tokens, EXIT_ERROR, EXIT_VOID};
use crate::api::Fail;
use crate::attribution::hub_env;
use crate::identity::{apply_identity_to, Identity, Kind};
use crate::send::Stop;
use crate::sentlog::{self, sent_db_path_text, uncollected_asks, SentRow, SENT_LOG_UNAVAILABLE};
use crate::writers::format_ymd_hm;
use crate::{gate, js, out, tz};
use gate::strip_terminal_controls;
use serde_json::{json, Map, Value};

/// What a pass is asked to do.
#[derive(Clone)]
pub struct PendingOpts {
    pub since_ms: f64,
    pub json: bool,
    pub channel: Option<String>,
    pub push: bool,
    pub self_args: Vec<String>,
    /// `--watch`: print only what was pushed.
    pub watch: bool,
    /// `--watch`: only these questions (`channel:ts`).
    pub only: Option<Vec<String>>,
    /// `--watch`: questions already looked at this round, skipped unless
    /// asked within the last day.
    pub skip: Option<Vec<String>>,
    pub undelivered: bool,
}

/// AskPendingItem: one answered-but-uncollected question.
pub struct Item {
    pub row: SentRow,
    pub link: String,
    pub question: String,
    pub answer: String,
    pub how: String,
    pub free_text: bool,
    pub alive: bool,
    pub collect: String,
    pub cursor: Option<String>,
    pub answered_ts: Option<String>,
    /// Set by `--push`: the pid that took the answer, and whether it was collected.
    pub pushed: Option<(f64, bool)>,
    /// Set by `--push`: why this answer reached nobody.
    pub undelivered: Option<String>,
}

/// What a pass leaves for the next one.
pub struct Pass {
    pub checked: Vec<String>,
    pub throttled: bool,
}

/// A sent-log mark a push pass makes while it reads.
enum Mark {
    Identity(String, String, String),
    Settled(String, String, i32),
}

/// `/channel_not_found|not_in_channel/`.
fn unreadable(message: &str) -> bool {
    message.contains("channel_not_found") || message.contains("not_in_channel")
}

/// A thread a question lives in, as askFetchAt reads it: `None` when it is
/// not a reply.
fn thread_of(row: &SentRow) -> Option<&str> {
    row.thread_ts.as_deref().filter(|t| !t.is_empty() && *t != row.ts)
}

/// askFindIdentity: for an ask logged before identities were recorded, from
/// another bot's DM, the configured bot that can read it (once per channel).
fn find_identity(c: &Ctx, row: &SentRow, bot: Option<&str>, ids: &[(String, Identity)], known: &mut Vec<(String, Option<String>)>) -> Result<Option<String>, Fail> {
    if let Some((_, who)) = known.iter().find(|(ch, _)| *ch == row.channel) {
        return Ok(who.clone());
    }
    let can_read = |token: Option<&str>| -> Result<Option<bool>, Fail> {
        let Some(token) = token.filter(|t| !t.is_empty()) else { return Ok(Some(false)) };
        match fetch_at(c, token, &row.channel, &row.ts, thread_of(row), None) {
            Ok(_) => Ok(Some(true)),
            Err(Fail::Error(m)) => Ok(if unreadable(&m) { Some(false) } else { None }),
            Err(e) => Err(e),
        }
    };
    let mut who = None;
    if can_read(bot)? == Some(false) {
        let me = hub_env(c.cfg, "IDENTITY");
        for (name, id) in ids {
            if id.kind != Kind::Bot || Some(name.as_str()) == me {
                continue;
            }
            let mut env = c.cfg.env.clone();
            match apply_identity_to(c.cfg, &mut env, name, ids) {
                Err(_) => return Err(Fail::HandBack),
                Ok(Err(_)) => continue,
                Ok(Ok(_)) => {}
            }
            if can_read(env.get("SLACK_BOT_TOKEN"))? == Some(true) {
                who = Some(name.clone());
                break;
            }
        }
    }
    known.push((row.channel.clone(), who.clone()));
    Ok(who)
}

/// askRowTokens: the tokens a logged question is read with (those of the
/// identity it was asked as, when that is not this run's), or why there
/// are none.
fn row_tokens(c: &Ctx, row: &SentRow, tokens: &Tokens, ids: &[(String, Identity)]) -> Result<Result<Tokens, String>, Fail> {
    let Some(who) = row.identity.as_deref().filter(|w| !w.is_empty()) else { return Ok(Ok(tokens.clone())) };
    if Some(who) == hub_env(c.cfg, "IDENTITY") {
        return Ok(Ok(tokens.clone()));
    }
    let mut env = c.cfg.env.clone();
    let kind = match apply_identity_to(c.cfg, &mut env, who, ids).map_err(|_| Fail::HandBack)? {
        Err(e) => return Ok(Err(e)),
        Ok(k) => k,
    };
    let get = |k: &str| env.get(k).map(str::to_string);
    Ok(match kind {
        Kind::Bot => Ok(Tokens { bot: get("SLACK_BOT_TOKEN"), user: get("SLACK_TOKEN"), cookie: None }),
        Kind::User => match get("SLACK_TOKEN").filter(|t| !t.is_empty()) {
            None => Err(format!("asked as @{who}, a profile identity: run the pass as that identity")),
            Some(t) => Ok(Tokens { user: Some(t), bot: None, cookie: None }),
        },
    })
}

#[derive(Default)]
struct Count {
    unanswered: usize,
    ambiguous: usize,
    resolved: usize,
    void: usize,
    explain: usize,
    throttled: usize,
}

/// What one question's look came to.
enum Seen {
    Item(Box<Item>),
    Problem(String),
    Counted,
}

/// cmdAskPending: one pass. Its output is printed here; a failure the
/// handler reports is `Err`.
pub fn cmd_ask_pending(c: &Ctx, tokens: &Tokens, ids: &[(String, Identity)], opts: &PendingOpts) -> Result<Pass, Stop> {
    let mut checked: Vec<String> = Vec::new();
    let all = match uncollected_asks(c.cfg, opts.since_ms).map_err(|_| Stop::HandBack)? {
        Some(rows) => rows,
        None => die(&format!("Error: {SENT_LOG_UNAVAILABLE}\n  ({})", sent_db_path_text(c.cfg).map_err(|_| Stop::HandBack)?), EXIT_ERROR),
    };
    let log_path = sent_db_path_text(c.cfg).map_err(|_| Stop::HandBack)?;
    let recent = tz::now_ms() - 24.0 * 3_600_000.0;
    let key = |r: &SentRow| format!("{}:{}", r.channel, r.ts);
    let mut rows: Vec<SentRow> = all
        .into_iter()
        .filter(|r| {
            opts.channel.as_deref().is_none_or(|ch| r.channel == ch || r.target.as_deref() == Some(ch))
                && opts.only.as_ref().is_none_or(|o| o.contains(&key(r)))
                && opts.skip.as_ref().is_none_or(|s| r.sent_at >= recent || !s.contains(&key(r)))
        })
        .collect();
    let mut pending: Vec<Item> = Vec::new();
    let mut count = Count::default();
    let mut explain_asked: Vec<String> = Vec::new();
    let mut problems: Vec<String> = Vec::new();
    let mut marks: Vec<Mark> = Vec::new();
    // The log is machine-wide, a token reads one workspace.
    let current_team = match (tokens.user.as_deref().filter(|t| !t.is_empty()), tokens.bot.as_deref().filter(|t| !t.is_empty())) {
        (Some(u), _) => self_identity(c.api, u, tokens.cookie.as_deref())?.map(|s| s.team).unwrap_or_default(),
        (None, Some(b)) => self_identity(c.api, b, None)?.map(|s| s.team).unwrap_or_default(),
        (None, None) => String::new(),
    };
    let mut other_teams: Vec<(String, usize)> = Vec::new();
    let mut channel_bots: Vec<(String, Option<String>)> = Vec::new();
    // Newest first.
    rows.reverse();
    let n_rows = rows.len();
    for (i, row) in rows.iter_mut().enumerate() {
        if let Some(team) = row.team.as_deref().filter(|t| !t.is_empty() && !current_team.is_empty() && *t != current_team) {
            match other_teams.iter_mut().find(|(t, _)| t == team) {
                Some(e) => e.1 += 1,
                None => other_teams.push((team.to_string(), 1)),
            }
            continue;
        }
        let link = super::collection_link(row.permalink.as_deref().unwrap_or(""), &row.channel, &row.ts, row.thread_ts.as_deref());
        let as_bot = row.as_bot != 0.0 && !row.as_bot.is_nan();
        checked.push(key(row));
        let after = row.delivered_cursor.clone().filter(|a| !a.is_empty());
        let seen = (|| -> Result<Seen, Fail> {
            if as_bot && row.identity.as_deref().is_none_or(str::is_empty) {
                if let Some(who) = find_identity(c, row, tokens.bot.as_deref(), ids, &mut channel_bots)? {
                    row.identity = Some(who.clone());
                    if opts.push {
                        marks.push(Mark::Identity(row.channel.clone(), row.ts.clone(), who));
                    }
                }
            }
            let rt = match row_tokens(c, row, tokens, ids)? {
                Ok(t) => t,
                Err(e) => return Ok(Seen::Problem(format!("{link}: {e}"))),
            };
            let token = if as_bot { rt.bot.clone() } else { rt.user.clone() };
            let Some(token) = token.filter(|t| !t.is_empty()) else {
                return Ok(Seen::Problem(format!("{link}: {}", if as_bot { "asked with --as-bot, but there is no bot token" } else { "no user token" })));
            };
            let cookie = if as_bot { None } else { rt.cookie.clone().filter(|c| !c.is_empty()) };
            let Some(msg) = fetch_at(c, &token, &row.channel, &row.ts, thread_of(row), cookie.as_deref())? else {
                return Ok(Seen::Problem(format!("{link}: message not found (deleted?)")));
            };
            let q = read_back(c, &token, &row.channel, &msg, cookie.as_deref());
            let settle = |marks: &mut Vec<Mark>, exit: i32| {
                if opts.push {
                    marks.push(Mark::Settled(row.channel.clone(), row.ts.clone(), exit));
                }
            };
            let p = match &q.parsed {
                AskParsed::Resolved { .. } => {
                    count.resolved += 1;
                    settle(&mut marks, 0);
                    return Ok(Seen::Counted);
                }
                AskParsed::Void { .. } => {
                    count.void += 1;
                    settle(&mut marks, EXIT_VOID);
                    return Ok(Seen::Counted);
                }
                AskParsed::Other => return Ok(Seen::Problem(format!("{link}: cannot be read as a `slack ask` question — {}", ask_explain_reject(&q.text)))),
                // Collecting a multi-select answer is not ported yet.
                AskParsed::Open(p) if p.multi => return Err(Fail::HandBack),
                AskParsed::Open(p) => p,
            };
            if q.audience.is_empty() && !q.broadcast {
                return Ok(Seen::Problem(format!("{link}: the question is addressed to nobody")));
            }
            let ctx = WaitCtx {
                channel_id: row.channel.clone(),
                ts: row.ts.clone(),
                ts_v: json!(row.ts),
                thread_parent_ts: row.thread_ts.clone().filter(|t| !t.is_empty()),
                question: p.question.clone(),
                reactable: p.reactable.clone(),
                overflow: p.overflow.clone(),
                thread_only: p.thread_only,
                seed_marker: ask_seed_marker(c.copies, &q.text).unwrap_or(ASK_MARKER).to_string(),
                lang: p.lang,
                audience: q.audience.clone(),
                broadcast: q.broadcast,
                asker_user_id: q.asker_user_id.clone(),
                asker_bot_id: q.asker_bot_id.clone(),
                timeout: 0.0,
                cookie: cookie.clone(),
                shown: link.clone(),
                as_bot,
                after: after.clone(),
                json: false,
                explain_exit: false,
                explain: p.explain,
            };
            let l = look(c, &token, &ctx)?;
            if l.voided {
                count.void += 1;
                settle(&mut marks, EXIT_VOID);
                return Ok(Seen::Counted);
            }
            let collect = resume_command(&link, as_bot, after.as_deref());
            if !l.explain_now.is_empty() {
                count.explain += 1;
                let who = l.explain_now.iter().map(|u| format!("<@{u}>")).collect::<Vec<_>>().join(" ");
                explain_asked.push(format!("{link}: \u{2139}\u{FE0F} an explanation was requested ({who}) — explain in the thread"));
            }
            let alive = sentlog::sender_alive(c.cfg, row).map_err(|_| Fail::HandBack)?;
            let base = |answer: String, how: String, free_text: bool| Item {
                row: row.clone(),
                link: link.clone(),
                question: p.question.clone(),
                answer,
                how,
                free_text,
                alive,
                collect: collect.clone(),
                cursor: None,
                answered_ts: None,
                pushed: None,
                undelivered: None,
            };
            if let Some(f) = l.found {
                let mut it = base(f.answer, f.how, false);
                it.answered_ts = f.ts.filter(|t| !t.is_empty());
                return Ok(Seen::Item(Box::new(it)));
            }
            match l.unchosen {
                Some((text, ts, false)) if row.delivered_answer.as_deref() != Some(text.as_str()) => {
                    let mut it = base(text, "reply (not a choice)".into(), true);
                    it.cursor = Some(next_cursor(&[Some(&row.ts), after.as_deref(), Some(&ts)]));
                    it.answered_ts = Some(ts);
                    Ok(Seen::Item(Box::new(it)))
                }
                Some((_, _, true)) => {
                    count.ambiguous += 1;
                    Ok(Seen::Counted)
                }
                _ => {
                    count.unanswered += 1;
                    Ok(Seen::Counted)
                }
            }
        })();
        match seen {
            Ok(Seen::Item(it)) => pending.push(*it),
            Ok(Seen::Problem(p)) => problems.push(p),
            Ok(Seen::Counted) => {}
            Err(Fail::RateLimit { retry_after, method }) => {
                // Probing on would only collect more 429s for the same method.
                checked.pop();
                count.throttled = n_rows - i;
                let e = Fail::RateLimit { retry_after, method };
                problems.push(format!("rate-limited by Slack ({}): {} question(s) not checked this pass", e.message(), count.throttled));
                break;
            }
            Err(Fail::Error(m)) => problems.push(format!("{link}: {m}")),
            Err(Fail::HandBack) => return Err(Stop::HandBack),
        }
    }

    // What printing needs that only the JavaScript may know: asked first,
    // while the invocation can still be handed back.
    let text_out = !opts.json;
    if text_out {
        tz::check_local_clock(c.cfg).map_err(|_| Stop::HandBack)?;
    }
    let mut asked_at: Vec<String> = Vec::new();
    if text_out {
        for it in &pending {
            asked_at.push(format_ymd_hm(it.row.sent_at / 1000.0).map_err(|_| Stop::HandBack)?);
        }
    }

    if opts.push {
        let lock = push::prepare_lock(c.cfg)?;
        // From here on the pass writes: no hand-back.
        out::commit_write("ask --pending --push");
        for m in &marks {
            match m {
                Mark::Identity(ch, ts, who) => sentlog::mark_ask_identity(c.cfg, ch, ts, who),
                Mark::Settled(ch, ts, exit) => sentlog::mark_ask_settled(c.cfg, ch, ts, *exit),
            }
        }
        if let Err(e) = push::push_all(c, &lock, &mut pending, &opts.self_args, &mut problems) {
            return Err(Stop::Error(e));
        }
    }
    let reached_nobody = |it: &Item| it.pushed.is_none() && it.row.pushed_answer.as_deref() != Some(it.answer.as_str());

    // A watcher's log carries what it did, not the whole list on every pass.
    let shown: Vec<usize> = (0..pending.len())
        .filter(|&i| {
            let it = &pending[i];
            if opts.watch {
                it.pushed.is_some()
            } else if opts.undelivered {
                reached_nobody(it)
            } else {
                true
            }
        })
        .collect();
    let pass = Pass { checked, throttled: count.throttled > 0 };
    if opts.watch && shown.is_empty() && problems.is_empty() {
        return Ok(pass);
    }
    if opts.json {
        for &i in &shown {
            let it = &pending[i];
            let r = &it.row;
            let text = |v: &Option<String>| v.clone().map_or(Value::Null, Value::from);
            let number = |v: Option<f64>| v.map_or(Value::Null, super::ls::num);
            let mut sender = Map::new();
            sender.insert("session_id".into(), text(&r.session_id));
            sender.insert("cli".into(), text(&r.cli));
            sender.insert("agent_pid".into(), number(r.agent_pid));
            sender.insert("pid".into(), super::ls::num(r.pid));
            sender.insert("alive".into(), Value::Bool(it.alive));
            sender.insert("cwd".into(), Value::from(r.cwd.clone()));
            sender.insert("git_branch".into(), text(&r.git_branch));
            sender.insert("host".into(), text(&r.host));
            let mut m = Map::new();
            m.insert("id".into(), super::ls::num(r.id));
            m.insert("link".into(), Value::from(it.link.clone()));
            m.insert("channel".into(), Value::from(r.channel.clone()));
            m.insert("ts".into(), Value::from(r.ts.clone()));
            m.insert("asked_at".into(), super::ls::num(r.sent_at));
            m.insert("question".into(), Value::from(it.question.clone()));
            m.insert("answer".into(), Value::from(it.answer.clone()));
            m.insert("how".into(), Value::from(it.how.clone()));
            m.insert("free_text".into(), Value::Bool(it.free_text));
            m.insert("sender".into(), Value::Object(sender));
            m.insert("delivered_at".into(), number(r.delivered_at));
            m.insert("collect".into(), Value::from(it.collect.clone()));
            if opts.push {
                m.insert("pushed".into(), it.pushed.map_or(Value::Null, |(pid, collected)| json!({ "pid": super::ls::num(pid), "collected": collected })));
            }
            if let Some(u) = it.undelivered.as_ref().filter(|u| !u.is_empty()) {
                m.insert("undelivered".into(), Value::from(u.clone()));
            }
            out::out(&js::stringify(&Value::Object(m)));
        }
    } else {
        // Grouped by the session that asked: the unit that has to be told.
        let mut groups: Vec<(String, Vec<usize>)> = Vec::new();
        for &i in &shown {
            let r = &pending[i].row;
            let key = match r.session_id.as_deref().filter(|s| !s.is_empty()) {
                Some(s) => format!("session {s}"),
                None => format!("pid {}", js::num_to_string(r.asker())),
            };
            match groups.iter_mut().find(|(k, _)| *k == key) {
                Some(g) => g.1.push(i),
                None => groups.push((key, vec![i])),
            }
        }
        for (key, items) in &groups {
            let first = &pending[items[0]];
            let r = &first.row;
            let branch = r.git_branch.as_deref().filter(|b| !b.is_empty()).map(|b| format!("  branch={}", strip_terminal_controls(b))).unwrap_or_default();
            out::out(&format!(
                "{}  {}  pid {} {}{branch}  cwd={}",
                strip_terminal_controls(key),
                strip_terminal_controls(r.cli.as_deref().unwrap_or("?")),
                js::num_to_string(r.asker()),
                if first.alive { "(alive)" } else { "(gone)" },
                strip_terminal_controls(&r.cwd)
            ));
            for &i in items {
                let it = &pending[i];
                out::out(&format!("  {}  ({})", strip_terminal_controls(&it.link), asked_at[i]));
                out::out(&format!("    Q: {}", strip_terminal_controls(&ask_flatten(&it.question))));
                out::out(&format!(
                    "    A: {}  — {}{}",
                    strip_terminal_controls(&ask_flatten(&it.answer)),
                    strip_terminal_controls(&it.how),
                    if it.free_text { " — not a decision" } else { "" }
                ));
                out::out(&format!("    collect: {}", strip_terminal_controls(&it.collect)));
                if let Some(u) = it.undelivered.as_ref().filter(|u| !u.is_empty()) {
                    out::out(&format!("    undelivered: {}", strip_terminal_controls(u)));
                }
                if let Some((pid, collected)) = it.pushed {
                    out::out(&format!("    pushed to pid {}{}", js::num_to_string(pid), if collected { ", collected ✅" } else { "" }));
                }
            }
        }
    }
    for p in &problems {
        out::err(&format!("  ({})", strip_terminal_controls(p)));
    }
    for p in &explain_asked {
        out::err(&format!("  ({})", strip_terminal_controls(p)));
    }
    for (team, n) in &other_teams {
        out::err(&format!("  ({n} question(s) belong to another workspace \"{}\" — check with slack -w <name> ask --pending)", strip_terminal_controls(team)));
    }
    let mut summary = format!("{} answered but not collected, {} unanswered", pending.len(), count.unanswered);
    if count.ambiguous > 0 {
        summary += &format!(", {} with a reply matching several choices (unsettled)", count.ambiguous);
    }
    if count.resolved > 0 {
        summary += &format!(", {} ✅ already collected", count.resolved);
    }
    if count.void > 0 {
        summary += &format!(", {} voided", count.void);
    }
    if count.explain > 0 {
        summary += &format!(", {} with an \u{2139}\u{FE0F} explain request", count.explain);
    }
    if count.throttled > 0 {
        summary += &format!(", {} not checked (rate-limited)", count.throttled);
    }
    if opts.push {
        summary += &format!(", {} pushed to the asker", pending.iter().filter(|it| it.pushed.is_some()).count());
    }
    if opts.undelivered {
        summary += &format!(", {} undelivered", pending.iter().filter(|it| reached_nobody(it)).count());
    }
    summary += &format!(" — checked {} uncollected question(s) (log: {log_path})", n_rows);
    out::err(&summary);
    Ok(pass)
}

/// askPushWatch without a relay (with one it is handed back): a full pass
/// now and every `--interval` minutes (2 mid-round, after a pass a 429 cut
/// short), printing only what each pushed. Never returns.
pub fn watch(c: &Ctx, tokens: &Tokens, ids: &[(String, Identity)], base: &PendingOpts, since: &str, minutes: f64) -> ! {
    out::err("slack ask --watch: no SLACK_RELAY_URL / SLACK_RELAY_TOKEN — checking every interval only");
    // A round: full passes until every question has been looked at once.
    let mut round: Vec<String> = Vec::new();
    loop {
        let since_ms = match sentlog::parse_since(c.cfg, since, tz::now_ms()) {
            Ok(Some(t)) => t,
            Ok(None) => base.since_ms,
            Err(_) => out::hand_back(),
        };
        let opts = PendingOpts { since_ms, watch: true, only: None, skip: Some(round.clone()), ..base.clone() };
        match cmd_ask_pending(c, tokens, ids, &opts) {
            Ok(pass) if pass.throttled => {
                for k in pass.checked {
                    if !round.contains(&k) {
                        round.push(k);
                    }
                }
            }
            Ok(_) => round.clear(),
            Err(Stop::Error(m)) => out::err(&format!("slack ask --watch: pass failed: {}", gate::friendly_slack_error(&m))),
            Err(Stop::HandBack) => out::hand_back(),
        }
        let wait = if round.is_empty() { minutes } else { minutes.min(2.0) } * 60_000.0;
        std::thread::sleep(std::time::Duration::from_secs_f64(wait / 1000.0));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unreadable_channels() {
        assert!(unreadable("Slack error on conversations.history?x: channel_not_found"));
        assert!(unreadable("not_in_channel"));
        assert!(!unreadable("Slack error on conversations.history: missing_scope"));
    }
}
