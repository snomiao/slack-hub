//! `slack ask --ls [--stale <dur>] [--state …] [--channel …] [--json]`:
//! ts/cli.ts cmdAskLs. The questions this machine's sent log holds, newest
//! first, each with its live state read from Slack (one read per question);
//! `--stale` prints, on stderr, the one `--void` command per identity that
//! would retire the open ones it lists.

use super::model::{ask_flatten, ask_parse_message, AskParsed, ASK_MARKER_PREFIX};
use super::wait::fetch_at;
use super::{die, hand_back_on, Ctx, Tokens, EXIT_ERROR};
use crate::api::Fail;
use crate::gate::{self, strip_terminal_controls};
use crate::sentlog::{parse_since, query_sent, sent_db_path_text, SentQuery, SENT_LOG_UNAVAILABLE};
use crate::{js, out, tz};
use serde_json::{Map, Value};

/// What `--ls` is given.
pub struct LsArgs {
    pub stale: Option<String>,
    pub state: String,
    pub channel: Option<String>,
    pub json: bool,
    pub limit: f64,
}

struct Item {
    state: &'static str,
    age_h: f64,
    as_bot: bool,
    channel: String,
    target: String,
    link: String,
    question: String,
    answer: Option<String>,
}

/// `Math.round(x)`: the nearest integer, a half rounded up.
pub fn math_round(x: f64) -> f64 {
    if !x.is_finite() {
        return x;
    }
    let f = x.floor();
    let r = if x - f >= 0.5 { f + 1.0 } else { f };
    // -0 stays -0 (Math.round(-0.2) is -0), which prints as 0 anyway.
    if r == 0.0 && x < 0.0 {
        -0.0
    } else {
        r
    }
}

/// A JavaScript number as a JSON value.
pub fn num(n: f64) -> Value {
    serde_json::Number::from_f64(n).map_or(Value::Null, Value::Number)
}

/// cmdAskLs.
pub fn cmd_ask_ls(c: &Ctx, tokens: &Tokens, a: &LsArgs) -> ! {
    let q = SentQuery { kind: "ask", channel: a.channel.as_deref(), limit: a.limit };
    // A throw here is yargs': its message, exit 1.
    let rows = match query_sent(c.cfg, &q) {
        Ok(Some(rows)) => rows,
        Ok(None) => die(&format!("Error: {SENT_LOG_UNAVAILABLE}\n  ({})", hand_back_on(sent_db_path_text(c.cfg))), EXIT_ERROR),
        Err(Fail::Error(m)) => die(&m, 1),
        Err(_) => out::hand_back(),
    };
    let stale_before = a.stale.as_deref().map(|s| match hand_back_on(parse_since(c.cfg, s, tz::now_ms())) {
        Some(t) => t,
        None => die(&format!("Error: --stale needs a duration like 24h / 3d (got {})", strip_terminal_controls(s)), EXIT_ERROR),
    });
    let mut items: Vec<Item> = Vec::new();
    for r in &rows {
        if stale_before.is_some_and(|b| r.sent_at > b) {
            continue;
        }
        let as_bot = r.as_bot != 0.0 && !r.as_bot.is_nan();
        let token = if as_bot { tokens.bot.as_deref() } else { tokens.user.as_deref() };
        let link = match r.permalink.as_deref() {
            Some(p) if !p.is_empty() => p.to_string(),
            _ => format!("{}:{}", r.channel, r.ts),
        };
        let mut state = "unknown";
        let first = r.text.split('\n').next().unwrap_or("");
        let mut question = first.strip_prefix(ASK_MARKER_PREFIX).unwrap_or(first).to_string();
        let mut answer = None;
        if let Some(token) = token.filter(|t| !t.is_empty()) {
            let thread = r.thread_ts.as_deref().filter(|t| !t.is_empty() && *t != r.ts);
            let cookie = if as_bot { None } else { tokens.cookie.as_deref() };
            match fetch_at(c, token, &r.channel, &r.ts, thread, cookie) {
                Ok(None) => state = "gone",
                Ok(Some(msg)) => {
                    let p = ask_parse_message(c.copies, gate::string(Some(&msg), "text").unwrap_or(""));
                    state = match &p {
                        AskParsed::Resolved { .. } => "answered",
                        AskParsed::Other => "edited",
                        AskParsed::Open(_) => "open",
                        AskParsed::Void { .. } => "void",
                    };
                    let q = match &p {
                        AskParsed::Open(o) => Some(&o.question),
                        AskParsed::Resolved { question, .. } | AskParsed::Void { question, .. } => Some(question),
                        AskParsed::Other => None,
                    };
                    if let Some(q) = q.filter(|q| !q.is_empty()) {
                        question = q.clone();
                    }
                    if let AskParsed::Resolved { answer: ans, .. } = p {
                        answer = Some(ans);
                    }
                }
                Err(Fail::HandBack) => out::hand_back(),
                Err(_) => state = "unknown",
            }
        }
        if a.state != "all" && state != a.state {
            continue;
        }
        items.push(Item {
            state,
            age_h: math_round((tz::now_ms() - r.sent_at) / 3600e3),
            as_bot,
            channel: r.channel.clone(),
            target: r.target.clone().unwrap_or_else(|| r.channel.clone()),
            link,
            question: ask_flatten(&question),
            answer,
        });
    }
    if a.json {
        let list: Vec<Value> = items
            .iter()
            .map(|it| {
                let mut m = Map::new();
                m.insert("state".into(), Value::from(it.state));
                m.insert("age_h".into(), num(it.age_h));
                m.insert("asBot".into(), Value::Bool(it.as_bot));
                m.insert("channel".into(), Value::from(it.channel.clone()));
                m.insert("target".into(), Value::from(it.target.clone()));
                m.insert("link".into(), Value::from(it.link.clone()));
                m.insert("question".into(), Value::from(it.question.clone()));
                if let Some(ans) = &it.answer {
                    m.insert("answer".into(), Value::from(ans.clone()));
                }
                Value::Object(m)
            })
            .collect();
        out::out(&js::stringify(&Value::Array(list)));
    } else {
        for it in &items {
            out::out(&format!(
                "{:<8} {:>4}h {}  {}  {}\n    {}",
                it.state,
                js::num_to_string(it.age_h),
                if it.as_bot { "bot " } else { "user" },
                strip_terminal_controls(&it.target),
                it.link,
                js::slice_utf16(&strip_terminal_controls(&it.question), 100)
            ));
        }
        let state = if a.state == "all" { String::new() } else { format!(" in state \"{}\"", a.state) };
        let older = a.stale.as_deref().map(|s| format!(", older than {s}")).unwrap_or_default();
        out::err(&format!("{} question(s){state}{older}.", items.len()));
    }
    // The bulk path: one gated command per identity, never an automatic void.
    let open: Vec<&Item> = items.iter().filter(|it| it.state == "open").collect();
    if a.stale.is_some() && !open.is_empty() {
        for bot in [false, true] {
            let mine: Vec<&&Item> = open.iter().filter(|it| it.as_bot == bot).collect();
            if mine.is_empty() {
                continue;
            }
            let voids = mine.iter().map(|it| format!("--void='{}'", it.link)).collect::<Vec<_>>().join(" ");
            out::err(&format!(
                "To void them ({}, {}):\n  slack ask {voids} --reason 'stale'{}",
                mine.len(),
                if bot { "bot" } else { "user" },
                if bot { " --as-bot" } else { "" }
            ));
        }
    }
    out::exit(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rounds_as_math_round() {
        for (x, want) in [(0.5, 1.0), (1.49, 1.0), (-0.5, -0.0), (-2.5, -2.0), (-2.6, -3.0), (0.49999999999999994, 0.0), (47.9, 48.0)] {
            assert_eq!(math_round(x), want, "{x}");
        }
        assert!(math_round(-0.2).is_sign_negative());
    }
}
