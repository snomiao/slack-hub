//! ts/poll.ts: the `poll` message format. `poll` keeps no local record
//! either, so `--results`/`--close` read the question and its choices back
//! out of the posted body: `poll_parse_message` reads what `poll_build_text`
//! and `poll_build_closed_text` write. Its instruction lines are Japanese
//! and fixed (unlike `ask`'s, they are not in the packs); the invalid-ballot
//! notice is `ask`'s (rs/src/ask/model.rs).

use super::model::{apply_invalid_notice, ask_flatten, is_invalid_notice, read_invalid_notice, Copies, Lang, ASK_KEYCAPS};
use crate::config::HandBack;
use crate::jsre::{self, Re};
use crate::js;
use serde_json::Value;

pub const POLL_MAX_CHOICES: usize = ASK_KEYCAPS.len();
/// The marker that says "this message is a `poll`" (🗳️).
pub const POLL_MARKER: &str = "ballot_box_with_ballot";
pub const POLL_MARKER_PREFIX: &str = ":ballot_box_with_ballot: ";
/// What `--close` stamps on a finished poll (📊).
pub const POLL_CLOSED_MARKER: &str = "bar_chart";
pub const POLL_CLOSED_PREFIX: &str = ":bar_chart: ";

const POLL_INSTRUCTION_SINGLE: &str = "_下のリアクションで投票してください (1 人 1 票、押し直しで変更できます)。_";
const POLL_INSTRUCTION_MULTI: &str = "_下のリアクションで投票してください (当てはまるものを *いくつでも* 押せます)。_";
/// `--multi` with the ☑️ submit pill: a voter's pills count once they press it.
const POLL_INSTRUCTION_MULTI_SUBMIT: &str = "_当てはまるものを *すべて* 押してから :ballot_box_with_check: を押すと投票になります (:ballot_box_with_check: のない票は数えません。締切まで押し直せます)。_";
/// The submit pill of a `--multi` poll (☑️).
pub const POLL_SUBMIT_MARKER: &str = "ballot_box_with_check";
/// The heading of the per-voter record `--close` writes under the tally.
const POLL_RECORD_HEADING: &str = "_投票の内訳:_";
const POLL_DEADLINE_PREFIX: &str = "_締切: ";
const POLL_DEADLINE_SUFFIX: &str = "_";

/// pollPill.
fn poll_pill(i: usize) -> String {
    format!(":{}:", ASK_KEYCAPS[i].0)
}

/// pollStripPill: the line less pill `i` and its space (either spelling).
fn poll_strip_pill(line: &str, i: usize) -> Option<&str> {
    for pre in [poll_pill(i), ASK_KEYCAPS[i].1.to_string()] {
        if let Some(rest) = line.strip_prefix(&format!("{pre} ")) {
            return Some(rest);
        }
    }
    None
}

/// pollIsPillLine.
fn poll_is_pill_line(line: &str) -> bool {
    (0..POLL_MAX_CHOICES).any(|i| poll_strip_pill(line, i).is_some())
}

/// pollFlatten.
pub fn poll_flatten(s: &str) -> String {
    ask_flatten(s)
}

/// PollTally: a choice and its count (`Number(…)` of the digits when read
/// back from a closed poll).
#[derive(Clone, Debug, PartialEq)]
pub struct PollTally {
    pub choice: String,
    pub count: f64,
}

/// pollBuildText: the open poll. `Err` is the Error it throws for a choice
/// count outside 1..10.
#[allow(clippy::too_many_arguments)]
pub fn poll_build_text(copies: &Copies, question: &str, body: &str, choices: &[String], multi: bool, submit: bool, deadline: &str, invalid: &[String]) -> Result<String, String> {
    if choices.is_empty() || choices.len() > POLL_MAX_CHOICES {
        return Err(format!("poll needs 1..{POLL_MAX_CHOICES} choices, got {}", choices.len()));
    }
    let mut lines: Vec<String> = vec![format!("{POLL_MARKER_PREFIX}*{question}*")];
    if !body.is_empty() {
        lines.push(String::new());
        lines.push(body.to_string());
    }
    lines.push(String::new());
    lines.extend(choices.iter().enumerate().map(|(i, s)| format!("{} {}", poll_pill(i), poll_flatten(s))));
    lines.push(String::new());
    if !deadline.is_empty() {
        lines.push(format!("{POLL_DEADLINE_PREFIX}{}{POLL_DEADLINE_SUFFIX}", poll_flatten(deadline)));
    }
    lines.push(
        match (multi, submit) {
            (false, _) => POLL_INSTRUCTION_SINGLE,
            (true, false) => POLL_INSTRUCTION_MULTI,
            (true, true) => POLL_INSTRUCTION_MULTI_SUBMIT,
        }
        .to_string(),
    );
    Ok(apply_invalid_notice(copies, &lines.join("\n"), if multi { &[] } else { invalid }, Lang::Ja))
}

/// pollBuildClosedText: the closed poll, its counts before the labels.
pub fn poll_build_closed_text(question: &str, tallies: &[PollTally], voters: Option<&[Vec<String>]>) -> String {
    let total: f64 = tallies.iter().map(|t| t.count).sum();
    let mut lines: Vec<String> = vec![format!("{POLL_CLOSED_PREFIX}*{question}*"), format!("_投票終了 (計 {} 票)_", js::num_to_string(total)), String::new()];
    lines.extend(tallies.iter().enumerate().map(|(i, t)| format!("{} ×{}  {}", poll_pill(i), js::num_to_string(t.count), poll_flatten(&t.choice))));
    let record = voters.map(poll_record_lines).unwrap_or_default();
    if !record.is_empty() {
        lines.push(String::new());
        lines.push(POLL_RECORD_HEADING.to_string());
        lines.extend(record);
    }
    lines.join("\n")
}

/// pollRecordLines: who voted for what, one line per voter in the order
/// they first appear (choice by choice): `<@U…> :one: :three:`.
pub fn poll_record_lines(voters: &[Vec<String>]) -> Vec<String> {
    let mut picks: Vec<(String, Vec<usize>)> = Vec::new();
    for (i, users) in voters.iter().enumerate() {
        for u in users {
            let at = match picks.iter().position(|(v, _)| v == u) {
                Some(at) => at,
                None => {
                    picks.push((u.clone(), Vec::new()));
                    picks.len() - 1
                }
            };
            if !picks[at].1.contains(&i) {
                picks[at].1.push(i);
            }
        }
    }
    picks.into_iter().map(|(u, is)| format!("<@{u}> {}", is.into_iter().map(poll_pill).collect::<Vec<_>>().join(" "))).collect()
}

/// The open poll as read back.
#[derive(Clone, Debug, PartialEq)]
pub struct OpenPoll {
    pub question: String,
    pub choices: Vec<String>,
    pub multi: bool,
    pub deadline: String,
    pub invalid: Vec<String>,
    /// With `multi`: votes count only with ☑️ pressed.
    pub submit: bool,
}

/// PollParsed.
#[derive(Clone, Debug, PartialEq)]
pub enum PollParsed {
    Open(OpenPoll),
    Closed { question: String, tallies: Vec<PollTally> },
    Other,
}

impl PollParsed {
    /// `.kind`: "open", "closed" or "other".
    #[allow(dead_code)] // `edit` and `tick` use it
    pub fn kind(&self) -> &'static str {
        match self {
            PollParsed::Open(_) => "open",
            PollParsed::Closed { .. } => "closed",
            PollParsed::Other => "other",
        }
    }
}

/// pollParseMessage: a poll read back out of Slack.
pub fn poll_parse_message(copies: &Copies, text: &str) -> PollParsed {
    let mut lines: Vec<&str> = text.split('\n').collect();

    if text.starts_with(POLL_CLOSED_PREFIX) {
        let q = &lines[0][POLL_CLOSED_PREFIX.len()..];
        let q = q.strip_prefix('*').unwrap_or(q);
        let question = q.strip_suffix('*').unwrap_or(q).to_string();
        let mut tallies = Vec::new();
        let count_re = Re::new(r"^×(\d+)  (.*)$", "").expect("a regex of ts/poll.ts");
        for k in 0..POLL_MAX_CHOICES {
            let Some(line) = lines.iter().filter_map(|l| poll_strip_pill(l, k)).find(|r| r.starts_with('×')) else { break };
            let u = jsre::utf16(line);
            let Some(m) = count_re.exec(&u, 0) else { return PollParsed::Other };
            tallies.push(PollTally { choice: m.text(&u, 2).unwrap_or_default(), count: js::string_to_number(&m.text(&u, 1).unwrap_or_default()) });
        }
        if tallies.is_empty() {
            return PollParsed::Other;
        }
        return PollParsed::Closed { question, tallies };
    }

    let last = lines.last().copied().unwrap_or("");
    let (multi, submit) = if last == POLL_INSTRUCTION_SINGLE {
        (false, false)
    } else if last == POLL_INSTRUCTION_MULTI {
        (true, false)
    } else if last == POLL_INSTRUCTION_MULTI_SUBMIT {
        (true, true)
    } else {
        return PollParsed::Other;
    };

    if let Some(rest) = lines[0].strip_prefix(POLL_MARKER_PREFIX) {
        lines[0] = rest;
    }
    if !lines[0].starts_with('*') {
        return PollParsed::Other;
    }
    let mut end = 0;
    while end < lines.len() && !(lines[end].ends_with('*') && (end > 0 || lines[0].len() > 1)) {
        end += 1;
    }
    if end >= lines.len() {
        return PollParsed::Other;
    }
    let joined = lines[..=end].join("\n");
    let q = joined.strip_prefix('*').unwrap_or(&joined);
    let question = q.strip_suffix('*').unwrap_or(q).to_string();

    let line = |i: isize| usize::try_from(i).ok().and_then(|i| lines.get(i).copied());
    let mut i = lines.len() as isize - 2;
    let invalid = read_invalid_notice(copies, text);
    if is_invalid_notice(copies, line(i)) {
        i -= 1;
    }
    let mut deadline = String::new();
    if let Some(dl) = line(i) {
        if dl.starts_with(POLL_DEADLINE_PREFIX) && dl.ends_with(POLL_DEADLINE_SUFFIX) && js::utf16_len(dl) > js::utf16_len(POLL_DEADLINE_PREFIX) + js::utf16_len(POLL_DEADLINE_SUFFIX) {
            deadline = dl[POLL_DEADLINE_PREFIX.len()..dl.len() - POLL_DEADLINE_SUFFIX.len()].to_string();
            i -= 1;
        }
    }
    if line(i) != Some("") {
        return PollParsed::Other;
    }
    i -= 1;
    let mut raw: Vec<&str> = Vec::new();
    while let Some(l) = line(i) {
        if !poll_is_pill_line(l) {
            break;
        }
        raw.insert(0, l);
        i -= 1;
    }
    if raw.is_empty() || raw.len() > POLL_MAX_CHOICES {
        return PollParsed::Other;
    }
    let mut choices = Vec::new();
    for (k, r) in raw.iter().enumerate() {
        match poll_strip_pill(r, k) {
            Some(rest) => choices.push(rest.to_string()),
            None => return PollParsed::Other,
        }
    }
    if line(i) != Some("") {
        return PollParsed::Other;
    }
    if i < end as isize + 1 {
        return PollParsed::Other;
    }
    PollParsed::Open(OpenPoll { question, choices, multi, deadline, invalid, submit })
}

/// One reaction as reactionsGet gives it: `String(name ?? "")` and its users.
#[derive(Clone, Debug, PartialEq)]
pub struct Reaction {
    pub name: String,
    pub users: Vec<String>,
}

/// reactionsGet's mapping of `message.reactions`; `HandBack` where it
/// throws a TypeError (not an array, an entry that is null or undefined).
pub fn reactions_of(resp: &Value) -> Result<Vec<Reaction>, HandBack> {
    let rs = js::get(js::get(Some(resp), "message"), "reactions");
    let rs = match rs {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Array(a)) => a,
        Some(_) => return Err(HandBack),
    };
    rs.iter()
        .map(|r| {
            if r.is_null() {
                return Err(HandBack);
            }
            let name = match js::get(Some(r), "name") {
                None | Some(Value::Null) => String::new(),
                v => js::to_string(v),
            };
            let users = match js::get(Some(r), "users") {
                Some(Value::Array(u)) => u.iter().map(|x| js::to_string(Some(x))).collect(),
                _ => Vec::new(),
            };
            Ok(Reaction { name, users })
        })
        .collect()
}

/// PollCount.
#[derive(Clone, Debug, PartialEq)]
pub struct PollCount {
    pub tallies: Vec<PollTally>,
    pub voters: Vec<Vec<String>>,
    pub ambiguous: Vec<String>,
    /// Submit polls only: voters holding pills without ☑️, not counted yet.
    pub unsubmitted: Option<Vec<String>>,
}

/// pollTally: count a ballot, the `exclude`d (the poster) never counted;
/// in single mode a voter on several pills counts for nothing.
pub fn poll_tally(choices: &[String], reactions: &[Reaction], exclude: &[String], multi: bool, submit: bool) -> PollCount {
    // new Map(…): a later entry of the same name wins.
    let users_of = |name: &str| reactions.iter().rev().find(|r| r.name == name).map(|r| r.users.clone()).unwrap_or_default();
    let mut picked: Vec<Vec<String>> = (0..choices.len()).map(|i| users_of(ASK_KEYCAPS[i].0).into_iter().filter(|u| !exclude.contains(u)).collect()).collect();
    let mut unsubmitted: Vec<String> = Vec::new();
    if submit {
        let submitted = users_of(POLL_SUBMIT_MARKER);
        for users in &picked {
            for u in users {
                if !submitted.contains(u) && !unsubmitted.contains(u) {
                    unsubmitted.push(u.clone());
                }
            }
        }
        picked = picked.into_iter().map(|users| users.into_iter().filter(|u| submitted.contains(u)).collect()).collect();
    }
    let mut ambiguous: Vec<String> = Vec::new();
    if !multi {
        let mut seen: Vec<(String, usize)> = Vec::new();
        for users in &picked {
            for u in users {
                match seen.iter_mut().find(|(s, _)| s == u) {
                    Some((_, n)) => *n += 1,
                    None => seen.push((u.clone(), 1)),
                }
            }
        }
        ambiguous = seen.into_iter().filter(|(_, n)| *n > 1).map(|(u, _)| u).collect();
    }
    let voters: Vec<Vec<String>> = picked.iter().map(|users| users.iter().filter(|u| !ambiguous.contains(u)).cloned().collect()).collect();
    let tallies = choices.iter().zip(&voters).map(|(choice, v)| PollTally { choice: choice.clone(), count: v.len() as f64 }).collect();
    PollCount { tallies, voters, ambiguous, unsubmitted: submit.then_some(unsubmitted) }
}

/// pollFormatTallies: the tally as printed, bars proportional to the leader.
pub fn poll_format_tallies(tallies: &[PollTally]) -> Vec<String> {
    let max = tallies.iter().map(|t| t.count).fold(1.0_f64, f64::max);
    tallies
        .iter()
        .enumerate()
        .map(|(i, t)| {
            let count = js::num_to_string(t.count);
            let pad = " ".repeat(3usize.saturating_sub(js::utf16_len(&count)));
            let bar = "█".repeat(js_round(t.count / max * 20.0) as usize);
            format!("{} {pad}{count}  {bar}{}{}", ASK_KEYCAPS[i].1, if t.count != 0.0 { " " } else { "" }, t.choice)
        })
        .collect()
}

/// Math.round.
fn js_round(x: f64) -> f64 {
    (x + 0.5).floor()
}
