//! `--wait` and `--waitFor`/`collect`: askPoller (one look at a question),
//! askWaitForAnswer (the loop, on the TypeScript's φ-growing delay),
//! askCollectNotes, askEmit, and cmdAskWaitFor with askReadBack (a posted
//! question read back from the message alone).

use super::model::{
    ask_build_resolved_text, ask_flatten, ask_is_explain_note, ask_match_choice, ask_next_poll_delay, ask_parse_message, ask_reply_picked, ask_resolved_how, ask_resolved_keep,
    ask_seed_marker, apply_invalid_notice, read_invalid_notice, AskFound, AskParsed, ChoiceMatch, Lang, ASK_EXPLAIN_MARKER, ASK_KEYCAPS, ASK_MARKER, ASK_OTHER_MARKER,
    ASK_OTHER_MARKERS, ASK_POLL_MIN_MS, ASK_RESOLVED_MARKER,
};
use super::{die, next_cursor, resume_command, slack, tagged_ids, Ctx, EXIT_ERROR, EXIT_EXPLAIN, EXIT_FREETEXT, EXIT_TIMEOUT, EXIT_UNCHOSEN, EXIT_VOID};
use crate::api::Fail;
use crate::gate::{self, strip_terminal_controls};
use crate::send::{get_permalink, Stop};
use crate::sentlog::{mark_ask_collected, mark_ask_delivered};
use crate::{js, jsre, out, quiet, target};
use serde_json::{json, Map, Value};

/// ASK_MAX_CONSECUTIVE_ERRORS.
const MAX_CONSECUTIVE_ERRORS: u32 = 8;
/// ASK_EXPLAIN_NOTE_MAX_PAGES.
const EXPLAIN_NOTE_MAX_PAGES: u32 = 10;

/// AskWaitCtx: everything the poller needs.
pub struct WaitCtx {
    pub channel_id: String,
    pub ts: String,
    /// The ts as the post answered it, for request bodies.
    pub ts_v: Value,
    pub thread_parent_ts: Option<String>,
    pub question: String,
    pub reactable: Vec<String>,
    pub overflow: Vec<String>,
    pub thread_only: bool,
    pub seed_marker: String,
    pub lang: Lang,
    pub audience: Vec<String>,
    pub broadcast: bool,
    pub asker_user_id: String,
    pub asker_bot_id: String,
    pub timeout: f64,
    pub cookie: Option<String>,
    pub shown: String,
    pub as_bot: bool,
    pub after: Option<String>,
    pub json: bool,
    pub explain_exit: bool,
    pub explain: bool,
}

/// `Number(m.ts)`.
fn ts_num(m: &Value) -> f64 {
    js::to_number(js::get(Some(m), "ts"))
}

/// `String(m.ts)`.
fn ts_str(m: &Value) -> String {
    js::to_string(js::get(Some(m), "ts"))
}

/// The subtypes that still count as a reply (ASK_ANSWERABLE_SUBTYPES).
fn answerable_subtype(m: &Value) -> bool {
    match js::get(Some(m), "subtype") {
        Some(Value::String(s)) => s == "thread_broadcast",
        _ => true,
    }
}

/// `[...messages].sort((a, b) => Number(a.ts) - Number(b.ts))`, for the
/// messages whose ts is a number (the others are skipped by every caller).
fn by_ts(msgs: &[Value]) -> Vec<&Value> {
    let mut v: Vec<&Value> = msgs.iter().filter(|m| !ts_num(m).is_nan()).collect();
    v.sort_by(|a, b| ts_num(a).partial_cmp(&ts_num(b)).unwrap_or(std::cmp::Ordering::Equal));
    v
}

/// isAnswerer: a person the question is addressed to, not the asker.
pub struct Audience<'a> {
    pub asker_user_id: &'a str,
    pub audience: &'a [String],
    pub broadcast: bool,
}

impl Audience<'_> {
    pub fn answerer(&self, user: Option<&Value>) -> Option<String> {
        let Some(Value::String(u)) = user else { return None };
        (!u.is_empty() && u != self.asker_user_id && (self.broadcast || self.audience.contains(u))).then(|| u.clone())
    }
}

/// AskNote: an audience reply that is not the answer.
pub struct Note {
    pub ts: String,
    pub user: String,
    pub text: String,
    pub permalink: Value,
}

/// AskNoteScope.
pub struct NoteScope<'a> {
    pub channel_id: &'a str,
    pub ts: &'a str,
    pub thread_parent_ts: Option<&'a str>,
    pub thread_only: bool,
    pub reply_count: Option<f64>,
    pub who: Audience<'a>,
    pub asker_user_id: &'a str,
    pub asker_bot_id: &'a str,
    pub cookie: Option<&'a str>,
}

/// The ts of the asker's next message after `ts`, bounding a DM's replies.
fn next_question_ts(msgs: &[Value], ts: &str, asker_user_id: &str, asker_bot_id: &str) -> f64 {
    let q = js::string_to_number(ts);
    msgs.iter()
        .filter(|m| {
            ts_num(m) > q
                && ((!asker_bot_id.is_empty() && js::get(Some(m), "bot_id") == Some(&Value::String(asker_bot_id.into())))
                    || (!asker_user_id.is_empty() && js::get(Some(m), "user") == Some(&Value::String(asker_user_id.into()))))
        })
        .map(ts_num)
        .fold(f64::INFINITY, f64::min)
}

/// askCollectNotes: the audience's replies after `after` (or the question),
/// oldest first, less those `skip` takes. Fail-soft.
pub fn collect_notes(c: &Ctx, token: &str, sc: &NoteScope, after: Option<&str>, mut skip: impl FnMut(&Value) -> Result<bool, Stop>) -> Result<Vec<Note>, Stop> {
    let mut pool: Vec<(String, Value)> = Vec::new();
    let put = |pool: &mut Vec<(String, Value)>, m: &Value| {
        let k = ts_str(m);
        match pool.iter_mut().find(|(t, _)| *t == k) {
            Some(e) => e.1 = m.clone(),
            None => pool.push((k, m.clone())),
        }
    };
    if sc.thread_parent_ts.is_some() || sc.reply_count != Some(0.0) {
        match slack::replies(c.api, token, sc.channel_id, sc.thread_parent_ts.unwrap_or(sc.ts), "100", sc.cookie) {
            Ok(rep) => {
                for m in slack::messages(&rep) {
                    put(&mut pool, &m);
                }
            }
            Err(Fail::HandBack) => return Err(Stop::HandBack),
            Err(e) => out::err(&format!("  (could not read the thread's follow-up notes: {})", e.message())),
        }
    }
    if !sc.thread_only && sc.thread_parent_ts.is_none() {
        match slack::history(c.api, token, sc.channel_id, "30", Some(sc.ts), sc.cookie, true) {
            Ok(hist) => {
                let msgs = slack::messages(&hist);
                let bound = next_question_ts(&msgs, sc.ts, sc.asker_user_id, sc.asker_bot_id);
                for m in &msgs {
                    if ts_num(m) < bound && !pool.iter().any(|(t, _)| *t == ts_str(m)) {
                        put(&mut pool, m);
                    }
                }
            }
            Err(Fail::HandBack) => return Err(Stop::HandBack),
            Err(e) => out::err(&format!("  (could not read the DM's follow-up notes: {})", e.message())),
        }
    }
    let q = js::string_to_number(sc.ts);
    let after_n = after.filter(|a| !a.is_empty()).map(js::string_to_number);
    let candidates: Vec<Value> = pool
        .into_iter()
        .map(|(_, m)| m)
        .filter(|m| ts_num(m) > q)
        .filter(|m| after_n.is_none_or(|a| ts_num(m) > a))
        .filter(|m| sc.who.answerer(js::get(Some(m), "user")).is_some() && !js::truthy(js::get(Some(m), "bot_id")))
        .filter(answerable_subtype)
        .filter(|m| matches!(js::get(Some(m), "text"), Some(Value::String(t)) if !js::trim(t).is_empty() && !ask_is_explain_note(c.copies, Some(t))))
        .collect();
    let mut out = Vec::new();
    for m in by_ts(&candidates) {
        if skip(m)? {
            continue;
        }
        let ts = ts_str(m);
        let permalink = match get_permalink(c.api, token, sc.channel_id, &ts, sc.cookie) {
            Ok(p) => p,
            Err(Fail::HandBack) => return Err(Stop::HandBack),
            Err(_) => json!(""),
        };
        out.push(Note { ts, user: js::to_string(js::get(Some(m), "user")), text: js::trim(gate::string(Some(m), "text").unwrap_or("")).to_string(), permalink });
    }
    Ok(out)
}

/// What askEmit reports.
pub struct Emit {
    pub status: &'static str,
    pub answer: Option<String>,
    pub how: Option<String>,
    pub who: Option<String>,
    pub reason: Option<String>,
    pub superseded_by: Option<String>,
    pub notes: Vec<Note>,
    pub cursor: String,
    pub explain: Vec<String>,
}

impl Emit {
    pub fn new(status: &'static str, cursor: String) -> Emit {
        Emit { status, answer: None, how: None, who: None, reason: None, superseded_by: None, notes: Vec::new(), cursor, explain: Vec::new() }
    }
}

/// askEmit: one JSON object on stdout with `json`; else the notes and the
/// resume line on stderr, the answer alone on stdout.
pub fn emit(c: &Ctx, token: &str, json_out: bool, shown: &str, as_bot: bool, cookie: Option<&str>, r: &Emit) {
    let opt = |v: &Option<String>| v.as_ref().map_or(Value::Null, |s| json!(s));
    if json_out {
        let mut o = Map::new();
        o.insert("status".into(), json!(r.status));
        o.insert("answer".into(), opt(&r.answer));
        o.insert("how".into(), opt(&r.how));
        o.insert("who".into(), opt(&r.who));
        if r.status == "void" {
            o.insert("reason".into(), json!(r.reason.clone().unwrap_or_default()));
            o.insert("supersededBy".into(), opt(&r.superseded_by));
        }
        if !r.explain.is_empty() {
            o.insert("explain".into(), json!(r.explain));
        }
        let notes: Vec<Value> = r.notes.iter().map(|n| json!({ "ts": n.ts, "user": n.user, "text": n.text, "permalink": n.permalink })).collect();
        o.insert("notes".into(), Value::Array(notes));
        o.insert("cursor".into(), json!(r.cursor));
        o.insert("permalink".into(), json!(shown));
        out::out(&js::stringify(&Value::Object(o)));
        return;
    }
    if !r.notes.is_empty() {
        out::err(&format!("  {} thread note(s) (separate from the answer):", r.notes.len()));
        for n in &r.notes {
            let who = strip_terminal_controls(&gate::user_name(c.api, token, &n.user, cookie));
            for (i, line) in n.text.split('\n').enumerate() {
                let lead = if i > 0 { " ".repeat(js::utf16_len(&who) + 2) } else { format!("{who}: ") };
                out::err(&format!("    {lead}{}", strip_terminal_controls(line)));
            }
        }
    }
    if r.status == "answered" {
        out::err(&format!("  To pick up later notes:  {}", resume_command(shown, as_bot, Some(&r.cursor))));
    }
    if let Some(a) = &r.answer {
        out::out(a);
    }
}

/// askReportVoid.
fn report_void(reason: &str, superseded_by: Option<&str>, shown: &str) {
    out::err(&format!("This question is void — it will never be answered. Stop waiting on it: {}", strip_terminal_controls(shown)));
    if !reason.is_empty() {
        out::err(&format!("  {}", strip_terminal_controls(reason)));
    }
    if let Some(s) = superseded_by.filter(|s| !s.is_empty()) {
        out::err(&format!("  New question: {}", strip_terminal_controls(s)));
    }
}

/// The earliest audience reply that picked none of the choices.
#[derive(Clone)]
struct Unchosen {
    text: String,
    who: String,
    ts: String,
    ambiguous: bool,
}

/// AskPollState.
#[derive(Default)]
struct PollState {
    unchosen: Option<Unchosen>,
    voided: Option<(String, Option<String>)>,
    reply_count: Option<f64>,
    own_text: Option<String>,
    explain_now: Vec<String>,
    explain_posted: bool,
}

/// askPoller: one `poll` is one look at the question. `read_only` (`ask
/// --pending`) drops the one write a look can make (the invalid-ballot
/// notice) and the progress lines on stderr.
struct Poller<'a> {
    c: &'a Ctx<'a>,
    token: &'a str,
    ctx: &'a WaitCtx,
    read_only: bool,
    state: PollState,
    other_reported: Vec<String>,
    explain_reported: Vec<String>,
    bot_cache: Vec<(String, bool)>,
    explain_noted: bool,
}

impl<'a> Poller<'a> {
    fn new(c: &'a Ctx<'a>, token: &'a str, ctx: &'a WaitCtx) -> Poller<'a> {
        Poller { c, token, ctx, read_only: false, state: PollState::default(), other_reported: Vec::new(), explain_reported: Vec::new(), bot_cache: Vec::new(), explain_noted: false }
    }

    fn cookie(&self) -> Option<&'a str> {
        self.ctx.cookie.as_deref()
    }

    fn who(&self) -> Audience<'a> {
        Audience { asker_user_id: &self.ctx.asker_user_id, audience: &self.ctx.audience, broadcast: self.ctx.broadcast }
    }

    fn candidates(&self) -> Vec<String> {
        self.ctx.reactable.iter().chain(&self.ctx.overflow).cloned().collect()
    }

    fn seen(&mut self, own: &Value) {
        let n = js::to_number(js::get(Some(own), "reply_count"));
        self.state.reply_count = Some(if n.is_nan() { 0.0 } else { n });
        if let Some(t) = gate::string(Some(own), "text") {
            self.state.own_text = Some(t.to_string());
        }
    }

    fn check_void(&mut self, own: &Value) -> bool {
        if let Some(t) = gate::string(Some(own), "text") {
            if let AskParsed::Void { reason, superseded_by, .. } = ask_parse_message(self.c.copies, t) {
                self.state.voided = Some((reason, superseded_by));
            }
        }
        self.state.voided.is_some()
    }

    fn reactions(msg: &Value) -> Vec<Value> {
        js::array(js::get(Some(msg), "reactions")).iter().map(|r| if r.is_object() { r.clone() } else { json!({}) }).collect()
    }

    fn answerers(&self, r: Option<&Value>) -> Vec<String> {
        let who = self.who();
        r.map(|r| js::array(js::get(Some(r), "users")).iter().filter_map(|u| who.answerer(Some(u))).collect()).unwrap_or_default()
    }

    /// humanChoices: every pill an answerer is on.
    fn human_choices(&self, msg: &Value) -> Vec<(usize, Vec<String>)> {
        let reactions = Self::reactions(msg);
        let mut out = Vec::new();
        for (i, (name, _)) in ASK_KEYCAPS.iter().enumerate().take(self.ctx.reactable.len()) {
            let r = reactions.iter().find(|x| js::get(Some(x), "name") == Some(&json!(name)));
            let users = self.answerers(r);
            if !users.is_empty() {
                out.push((i, users));
            }
        }
        out
    }

    /// noteInvalid: the question's invalid-ballot line brought in line.
    fn note_invalid(&mut self, msg: &Value, offenders: &[String]) {
        if self.read_only {
            return;
        }
        let text = gate::string(Some(msg), "text").unwrap_or("");
        if text.is_empty() {
            return;
        }
        let next = apply_invalid_notice(self.c.copies, text, offenders, self.ctx.lang);
        if next == text {
            return;
        }
        if let Err(e) = slack::edit_plain(self.c.api, self.token, &self.ctx.channel_id, &self.ctx.ts_v, &next, self.cookie()) {
            out::err(&format!("  (could not add the notice to the question text: {})", slack::message(e)));
        }
    }

    /// noteOther: who pressed ➕ (or ❓), once per person.
    fn note_other(&mut self, msg: &Value) {
        for r in Self::reactions(msg) {
            let Some(Value::String(name)) = js::get(Some(&r), "name") else { continue };
            if !ASK_OTHER_MARKERS.contains(&name.as_str()) {
                continue;
            }
            let glyph = if name == ASK_OTHER_MARKER { "➕" } else { "❓" };
            for u in self.answerers(Some(&r)) {
                if self.other_reported.contains(&u) {
                    continue;
                }
                self.other_reported.push(u.clone());
                if !self.read_only {
                    out::err(&format!("  (<@{u}> pressed {glyph} other; waiting for their reply)"));
                }
            }
        }
    }

    /// isBotUser: `None` when it cannot be told (not cached).
    fn is_bot_user(&mut self, u: &str) -> Result<Option<bool>, Fail> {
        if u == "USLACKBOT" {
            return Ok(Some(true));
        }
        if let Some((_, b)) = self.bot_cache.iter().find(|(k, _)| k == u) {
            return Ok(Some(*b));
        }
        match self.c.api.get(self.token, "users.info", &[("user", u)], self.cookie()) {
            Ok(r) => match js::get(js::get(Some(&r), "user"), "is_bot") {
                Some(Value::Bool(b)) => {
                    self.bot_cache.push((u.to_string(), *b));
                    Ok(Some(*b))
                }
                _ => Ok(None),
            },
            Err(Fail::HandBack) => Err(Fail::HandBack),
            Err(_) => Ok(None),
        }
    }

    /// postExplainNote: one thread note per question, found by its copy.
    fn post_explain_note(&mut self) -> Result<&'static str, Fail> {
        let root = self.ctx.thread_parent_ts.clone().unwrap_or_else(|| self.ctx.ts.clone());
        let q = js::string_to_number(&self.ctx.ts);
        let mut cursor: Option<String> = None;
        let mut pages = 0;
        loop {
            match slack::replies_page(self.c.api, self.token, &self.ctx.channel_id, &root, &self.ctx.ts, cursor.as_deref(), self.cookie()) {
                Ok(rep) => {
                    if slack::messages(&rep).iter().any(|m| ts_num(m) > q && ask_is_explain_note(self.c.copies, gate::string(Some(m), "text"))) {
                        return Ok("exists");
                    }
                    let next = match js::coalesce(js::get(js::get(Some(&rep), "response_metadata"), "next_cursor"), None) {
                        None => String::new(),
                        v => js::to_string(v),
                    };
                    if next.is_empty() {
                        break;
                    }
                    cursor = Some(next);
                    pages += 1;
                    if pages >= EXPLAIN_NOTE_MAX_PAGES {
                        return Ok("exists");
                    }
                }
                Err(Fail::HandBack) => return Err(Fail::HandBack),
                Err(e) => {
                    out::err(&format!("  (could not read the thread, so the explain-request note has not been posted yet: {})", e.message()));
                    return Ok("unread");
                }
            }
        }
        let note = self.c.copies.of(self.ctx.lang).explain_note.clone();
        if let Err(e) = slack::send_plain(self.c.api, self.token, &self.ctx.channel_id, &note, Some(&root), self.cookie(), None) {
            out::err(&format!("  (could not post the explain-request note to the thread: {})", slack::message(e)));
            return Ok("failed");
        }
        Ok("posted")
    }

    /// noteExplain: who is on ℹ️ now (people only), and the thread note.
    fn note_explain(&mut self, msg: &Value) -> Result<(), Fail> {
        let reactions = Self::reactions(msg);
        let r = reactions.iter().find(|x| js::get(Some(x), "name") == Some(&json!(ASK_EXPLAIN_MARKER)));
        let mut now = Vec::new();
        for u in self.answerers(r) {
            if self.is_bot_user(&u)? != Some(false) {
                continue;
            }
            now.push(u.clone());
            if self.explain_reported.contains(&u) {
                continue;
            }
            self.explain_reported.push(u.clone());
            if !self.read_only {
                out::err(&format!("  (<@{u}> pressed \u{2139}\u{FE0F} explain — not an answer. Explain in the thread; still waiting for an answer)"));
            }
        }
        let any = !now.is_empty();
        self.state.explain_now = now;
        if any && !self.explain_noted && !self.read_only {
            let r = self.post_explain_note()?;
            if r != "unread" {
                self.explain_noted = true;
                self.state.explain_posted = r == "posted";
            }
        }
        Ok(())
    }

    fn answer_from_reactions(&mut self, msg: &Value) -> Result<Option<AskFound>, Fail> {
        if self.ctx.explain {
            self.note_explain(msg)?;
        }
        if !self.ctx.reactable.is_empty() {
            self.note_other(msg);
        }
        let picks = self.human_choices(msg);
        if picks.len() <= 1 && !read_invalid_notice(self.c.copies, gate::string(Some(msg), "text").unwrap_or("")).is_empty() {
            self.note_invalid(msg, &[]);
        }
        if picks.is_empty() {
            return Ok(None);
        }
        let copy = self.c.copies.of(self.ctx.lang);
        if picks.len() == 1 {
            let (index, users) = &picks[0];
            let how = copy.how_reaction(ASK_KEYCAPS[*index].1).map_err(|_| Fail::HandBack)?;
            return Ok(Some(AskFound { answer: self.ctx.reactable[*index].clone(), how, who: Some(users[0].clone()), ts: None, choice: Some(index + 1) }));
        }
        let glyphs = picks.iter().map(|(i, _)| ASK_KEYCAPS[*i].1).collect::<Vec<_>>().join(" / ");
        let mut per_user: Vec<(String, usize)> = Vec::new();
        for (_, users) in &picks {
            for u in users {
                match per_user.iter_mut().find(|(k, _)| k == u) {
                    Some(e) => e.1 += 1,
                    None => per_user.push((u.clone(), 1)),
                }
            }
        }
        let mut multi: Vec<String> = per_user.into_iter().filter(|(_, n)| *n > 1).map(|(u, _)| u).collect();
        if !self.read_only {
            out::err(&if multi.is_empty() {
                format!("  (answers are split: {glyphs}; waiting until they agree on one)")
            } else {
                format!("  ({glyphs} are pressed at once; waiting until it is narrowed to one)")
            });
        }
        multi.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
        self.note_invalid(msg, &multi);
        Ok(None)
    }

    // `!(a > b)`, as the TypeScript writes it: NaN is never after anything.
    #[allow(clippy::neg_cmp_op_on_partial_ord)]
    fn answer_from_messages(&mut self, messages: &[Value], before: f64) -> Result<Option<AskFound>, Fail> {
        let q = js::string_to_number(&self.ctx.ts);
        let after = self.ctx.after.as_deref().filter(|a| !a.is_empty()).map(js::string_to_number);
        let candidates = self.candidates();
        let copy = self.c.copies.of(self.ctx.lang);
        for m in by_ts(messages) {
            let n = ts_num(m);
            if !(n > q) {
                continue;
            }
            if after.is_some_and(|a| !(n > a)) {
                continue;
            }
            let Some(user) = self.who().answerer(js::get(Some(m), "user")) else { continue };
            if !answerable_subtype(m) {
                continue;
            }
            if n >= before {
                break;
            }
            let t = js::trim(gate::string(Some(m), "text").unwrap_or("")).to_string();
            if t.is_empty() || (self.ctx.explain && ask_is_explain_note(self.c.copies, Some(&t))) {
                continue;
            }
            if candidates.is_empty() {
                return Ok(Some(AskFound { answer: t, how: copy.how_reply.clone(), who: Some(user), ts: Some(ts_str(m)), choice: None }));
            }
            let ambiguous = match ask_match_choice(&t, &candidates).map_err(|_| Fail::HandBack)? {
                ChoiceMatch::Chosen(i) => {
                    let how = copy.how_reply_n(i).map_err(|_| Fail::HandBack)?;
                    return Ok(Some(AskFound { answer: candidates[i - 1].clone(), how, who: Some(user), ts: Some(ts_str(m)), choice: Some(i) }));
                }
                ChoiceMatch::Ambiguous(_) => true,
                ChoiceMatch::None => false,
            };
            let replace = match &self.state.unchosen {
                None => true,
                Some(u) => (u.ambiguous && !ambiguous) || (u.ambiguous == ambiguous && n < js::string_to_number(&u.ts)),
            };
            if replace {
                self.state.unchosen = Some(Unchosen { text: t, who: user, ts: ts_str(m), ambiguous });
            }
        }
        Ok(None)
    }

    fn own<'m>(&self, messages: &'m [Value]) -> Option<&'m Value> {
        messages.iter().find(|m| js::strict_eq(js::get(Some(m), "ts"), Some(&self.ctx.ts_v)))
    }

    /// poll: one look.
    fn poll(&mut self) -> Result<Option<AskFound>, Fail> {
        self.state.unchosen = None;
        let ctx = self.ctx;
        let cookie = self.cookie();
        if let Some(parent) = &ctx.thread_parent_ts {
            let rep = slack::replies(self.c.api, self.token, &ctx.channel_id, parent, "100", cookie)?;
            let messages = slack::messages(&rep);
            if let Some(own) = self.own(&messages).cloned() {
                self.seen(&own);
                if self.check_void(&own) {
                    return Ok(None);
                }
                if let Some(f) = self.answer_from_reactions(&own)? {
                    return Ok(Some(f));
                }
            }
            return self.answer_from_messages(&messages, f64::INFINITY);
        }
        let hist = slack::history(self.c.api, self.token, &ctx.channel_id, "30", Some(&ctx.ts), cookie, true)?;
        let messages = slack::messages(&hist);
        let own = self.own(&messages).cloned();
        if let Some(own) = &own {
            self.seen(own);
            if self.check_void(own) {
                return Ok(None);
            }
            if let Some(f) = self.answer_from_reactions(own)? {
                return Ok(Some(f));
            }
        }
        if !ctx.thread_only {
            let bound = next_question_ts(&messages, &ctx.ts, &ctx.asker_user_id, &ctx.asker_bot_id);
            if let Some(f) = self.answer_from_messages(&messages, bound)? {
                return Ok(Some(f));
            }
        }
        if let Some(own) = &own {
            if js::to_number(js::get(Some(own), "reply_count")) > 0.0 {
                let rep = slack::replies(self.c.api, self.token, &ctx.channel_id, &ctx.ts, "30", cookie)?;
                if let Some(f) = self.answer_from_messages(&slack::messages(&rep), f64::INFINITY)? {
                    return Ok(Some(f));
                }
            }
        }
        Ok(None)
    }
}

fn now() -> f64 {
    quiet::now_ms() as f64
}

/// What one read-only look at a question found (`askPoller(token, ctx,
/// true).poll()` and its state), for `ask --pending`.
pub struct Look {
    pub found: Option<AskFound>,
    /// The earliest audience reply that picked none of the choices: its
    /// text, ts, and whether it matched several.
    pub unchosen: Option<(String, String, bool)>,
    pub voided: bool,
    /// Who is on ℹ️ now (people only).
    pub explain_now: Vec<String>,
}

/// One read-only look: no write, nothing on stderr.
pub fn look(c: &Ctx, token: &str, ctx: &WaitCtx) -> Result<Look, Fail> {
    let mut p = Poller::new(c, token, ctx);
    p.read_only = true;
    let found = p.poll()?;
    Ok(Look {
        found,
        unchosen: p.state.unchosen.take().map(|u| (u.text, u.ts, u.ambiguous)),
        voided: p.state.voided.is_some(),
        explain_now: std::mem::take(&mut p.state.explain_now),
    })
}

/// The choices as the stderr lines list them.
fn choices_line(candidates: &[String]) -> String {
    candidates.iter().enumerate().map(|(i, x)| format!("{}. {}", i + 1, strip_terminal_controls(&ask_flatten(x)))).collect::<Vec<_>>().join("  ")
}

/// askWaitForAnswer: poll until answered; never returns.
pub fn ask_wait_for_answer(c: &Ctx, token: &str, ctx: &WaitCtx) -> ! {
    let cookie = ctx.cookie.as_deref();
    let mut p = Poller::new(c, token, ctx);
    let candidates = p.candidates();
    let mut unchosen_reported = String::new();
    let deadline = now() + ctx.timeout * 1000.0;
    let started = now();
    let mut errors = 0;
    let mut delay = ASK_POLL_MIN_MS;
    let mut cool = 0.0;
    let after = ctx.after.as_deref();
    let ts = ctx.ts.as_str();
    let unchosen;
    loop {
        let found = match p.poll() {
            Ok(f) => {
                errors = 0;
                f
            }
            Err(Fail::RateLimit { retry_after, .. }) => {
                cool = retry_after * 1000.0;
                None
            }
            Err(Fail::HandBack) => out::hand_back(),
            Err(e) => {
                errors += 1;
                if errors >= MAX_CONSECUTIVE_ERRORS {
                    die(&format!("Error: Slack requests failed {errors} times in a row: {}", e.message()), EXIT_ERROR);
                }
                out::err(&format!("  (Slack error {errors}/{MAX_CONSECUTIVE_ERRORS}, retrying: {})", e.message()));
                None
            }
        };
        let current = p.state.unchosen.clone();
        if let Some((reason, sup)) = p.state.voided.clone() {
            report_void(&reason, sup.as_deref(), &ctx.shown);
            if ctx.json {
                let mut r = Emit::new("void", next_cursor(&[Some(ts), after]));
                r.reason = Some(reason);
                r.superseded_by = sup;
                emit(c, token, true, &ctx.shown, ctx.as_bot, cookie, &r);
            }
            out::exit(EXIT_VOID);
        }
        if let Some(found) = found {
            let who = p.who();
            let found_ts = found.ts.clone();
            let notes = collect_notes(
                c,
                token,
                &NoteScope {
                    channel_id: &ctx.channel_id,
                    ts,
                    thread_parent_ts: ctx.thread_parent_ts.as_deref(),
                    thread_only: ctx.thread_only,
                    reply_count: p.state.reply_count,
                    who,
                    asker_user_id: &ctx.asker_user_id,
                    asker_bot_id: &ctx.asker_bot_id,
                    cookie,
                },
                after,
                |m| Ok(found_ts.is_some() && js::get(Some(m), "ts") == found_ts.as_ref().map(|t| json!(t)).as_ref()),
            )
            .unwrap_or_else(|e| super::fail(e, EXIT_ERROR));
            mark_resolved(c, token, ctx, &p.state, &found);
            let mut tss: Vec<Option<&str>> = vec![Some(ts), after, found.ts.as_deref()];
            tss.extend(notes.iter().map(|n| Some(n.ts.as_str())));
            let mut r = Emit::new("answered", next_cursor(&tss));
            r.answer = Some(found.answer.clone());
            r.how = Some(found.how.clone());
            mark_ask_collected(c.cfg, &ctx.channel_id, ts, &found.answer, &r.cursor);
            r.who = found.who.clone();
            r.notes = notes;
            emit(c, token, ctx.json, &ctx.shown, ctx.as_bot, cookie, &r);
            out::exit(0);
        }
        if p.state.explain_posted && ctx.explain_exit {
            out::err(&format!(
                "  An explanation was requested (the question is still open). Explain in the thread, then collect with:  {}",
                resume_command(&ctx.shown, ctx.as_bot, after)
            ));
            if ctx.json {
                let mut r = Emit::new("explain", next_cursor(&[Some(ts), after]));
                r.explain = p.state.explain_now.clone();
                emit(c, token, true, &ctx.shown, ctx.as_bot, cookie, &r);
            }
            out::exit(EXIT_EXPLAIN);
        }
        if let Some(u) = current.as_ref().filter(|u| !u.ambiguous) {
            let who = if u.who.is_empty() { u.who.clone() } else { gate::user_name(c.api, token, &u.who, cookie) };
            out::err(&format!("  ({} replied with something that is not a choice — not a decision. Printing the reply on stdout)", strip_terminal_controls(&who)));
            out::err(&format!("  Choices: {}", choices_line(&candidates)));
            out::err(&format!("  {}", ctx.shown));
            out::err(&format!("  To wait for what comes after this reply:  {}", resume_command(&ctx.shown, ctx.as_bot, Some(&u.ts))));
            let cursor = next_cursor(&[Some(ts), after, Some(&u.ts)]);
            mark_ask_delivered(c.cfg, &ctx.channel_id, ts, &u.text, &cursor);
            if ctx.json {
                let mut r = Emit::new("freetext", cursor);
                r.answer = Some(u.text.clone());
                r.who = Some(u.who.clone());
                r.explain = p.state.explain_now.clone();
                emit(c, token, true, &ctx.shown, ctx.as_bot, cookie, &r);
            } else {
                out::out(&u.text);
            }
            out::exit(EXIT_FREETEXT);
        }
        if let Some(u) = current.as_ref().filter(|u| u.ts != unchosen_reported) {
            unchosen_reported = u.ts.clone();
            let who = if u.who.is_empty() { u.who.clone() } else { gate::user_name(c.api, token, &u.who, cookie) };
            out::err(&format!("  ({}'s reply matches several choices; waiting until it is narrowed to one)", strip_terminal_controls(&who)));
            out::err(&format!("    \"{}\"", strip_terminal_controls(&u.text)));
        }
        if now() >= deadline {
            unchosen = current;
            break;
        }
        let wait = delay.max(cool).min((deadline - now()).max(0.0));
        out::commit();
        std::thread::sleep(std::time::Duration::from_secs_f64(wait.max(0.0) / 1000.0));
        cool = 0.0;
        delay = ask_next_poll_delay(delay, now() - started);
    }
    if let Some(u) = unchosen {
        out::err("Error: there was a reply, but it matches several choices so it cannot be settled (the message is left in place)");
        out::err(&format!("  Reply: \"{}\"", strip_terminal_controls(&u.text)));
        out::err(&format!("  Choices: {}", choices_line(&candidates)));
        out::err(&format!("  {}", ctx.shown));
        out::err(&format!("  Reply in the thread, then collect with:  {}", resume_command(&ctx.shown, ctx.as_bot, after)));
        if ctx.json {
            let mut r = Emit::new("ambiguous", next_cursor(&[Some(ts), after]));
            r.explain = p.state.explain_now.clone();
            emit(c, token, true, &ctx.shown, ctx.as_bot, cookie, &r);
        }
        out::exit(EXIT_UNCHOSEN);
    }
    if ctx.timeout == 0.0 {
        out::err(&format!("No answer yet: {}", ctx.shown));
    } else {
        out::err(&format!("Error: no answer within {} (the message is left in place)", super::ask_format_timeout(ctx.timeout)));
        out::err(&format!("  {}", ctx.shown));
        out::err(&format!("  To collect later:  {}", resume_command(&ctx.shown, ctx.as_bot, after)));
    }
    if ctx.json {
        let mut r = Emit::new("timeout", next_cursor(&[Some(ts), after]));
        r.explain = p.state.explain_now.clone();
        emit(c, token, true, &ctx.shown, ctx.as_bot, cookie, &r);
    }
    out::exit(EXIT_TIMEOUT)
}

/// markResolved: our pills off, the ✅ body, ✅ for the marker.
fn mark_resolved(c: &Ctx, token: &str, ctx: &WaitCtx, state: &PollState, found: &AskFound) {
    let cookie = ctx.cookie.as_deref();
    for name in super::keycap_names(ctx.reactable.len()) {
        let _ = slack::reaction_remove(c.api, token, &ctx.channel_id, &ctx.ts_v, name, cookie);
    }
    let who = match found.who.as_deref().filter(|w| !w.is_empty()) {
        Some(w) => gate::user_name(c.api, token, w, cookie),
        None => String::new(),
    };
    if !who.is_empty() {
        out::err(&format!("  Answered by: {}", strip_terminal_controls(&who)));
    }
    let keep = state.own_text.as_deref().and_then(|t| ask_resolved_keep(c.copies, t, found.choice));
    let text = ask_build_resolved_text(c.copies, &ctx.question, found, &who, ctx.lang, keep.as_ref()).unwrap_or_else(|_| out::hand_back());
    if let Err(e) = slack::edit_plain(c.api, token, &ctx.channel_id, &ctx.ts_v, &text, cookie) {
        out::err(&format!("  (failed to update the original message: {})", slack::message(e)));
        return;
    }
    if slack::reaction_add(c.api, token, &ctx.channel_id, &ctx.ts_v, ASK_RESOLVED_MARKER, cookie).is_ok() {
        let _ = slack::reaction_remove(c.api, token, &ctx.channel_id, &ctx.ts_v, &ctx.seed_marker, cookie);
    }
    if ctx.explain {
        let _ = slack::reaction_remove(c.api, token, &ctx.channel_id, &ctx.ts_v, ASK_EXPLAIN_MARKER, cookie);
    }
}

/// What `--waitFor`/`collect` is given.
pub struct WaitForArgs {
    pub link: String,
    pub timeout: f64,
    pub as_bot: bool,
    pub json: bool,
    pub cookie: Option<String>,
    pub after: Option<String>,
    pub explain_exit: bool,
}

/// `/^([A-Za-z0-9]+):(\d{10}\.\d{6})$/`: the `C…:ts` fallback link.
pub fn channel_ts(link: &str) -> Option<(String, String)> {
    let (ch, ts) = link.rsplit_once(':')?;
    let ts_ok = ts.len() == 17 && ts.bytes().enumerate().all(|(i, b)| if i == 10 { b == b'.' } else { b.is_ascii_digit() });
    (!ch.is_empty() && ch.bytes().all(|b| b.is_ascii_alphanumeric()) && ts_ok).then(|| (ch.to_string(), ts.to_string()))
}

/// Where a permalink (or `C…:ts`) points: the channel, the message, and the
/// thread it is a reply in (`None` when it is not one).
pub fn locate(link: &str) -> Option<(String, String, Option<String>)> {
    if let Some(url) = target::parse_slack_permalink(link) {
        if let Some(ts) = url.ts.filter(|t| !t.is_empty()) {
            let thread = url.thread_ts.filter(|t| !t.is_empty() && *t != ts);
            return Some((url.channel, ts, thread));
        }
    }
    channel_ts(link).map(|(c, t)| (c, t, None))
}

/// askFetchAt: the message itself, from its thread when it is a reply.
pub fn fetch_at(c: &Ctx, token: &str, channel_id: &str, ts: &str, thread_ts: Option<&str>, cookie: Option<&str>) -> Result<Option<Value>, Fail> {
    let msgs = match thread_ts {
        Some(tt) => slack::messages(&slack::replies(c.api, token, channel_id, tt, "100", cookie)?),
        None => slack::messages(&slack::history(c.api, token, channel_id, "1", Some(ts), cookie, true)?),
    };
    Ok(msgs.into_iter().find(|m| js::get(Some(m), "ts") == Some(&json!(ts))))
}

/// askReadBack: a posted question and who may answer it, from the message.
pub struct ReadBack {
    pub text: String,
    pub parsed: AskParsed,
    pub audience: Vec<String>,
    pub broadcast: bool,
    pub asker_user_id: String,
    pub asker_bot_id: String,
}

pub fn read_back(c: &Ctx, token: &str, channel_id: &str, msg: &Value, cookie: Option<&str>) -> ReadBack {
    let text = gate::string(Some(msg), "text").unwrap_or("").to_string();
    let parsed = ask_parse_message(c.copies, &text);
    let asker_user_id = gate::string(Some(msg), "user").unwrap_or("").to_string();
    let asker_bot_id = gate::string(Some(msg), "bot_id").unwrap_or("").to_string();
    let broadcast = jsre::Re::new(r"<!(here|channel|everyone)(\^[^>]*)?(\|[^>]*)?>", "").expect("the TypeScript's own pattern").test(&text);
    let mut audience: Vec<String> = Vec::new();
    for id in tagged_ids(&text, false) {
        if id != asker_user_id && !audience.contains(&id) {
            audience.push(id);
        }
    }
    if parsed != AskParsed::Other && audience.is_empty() && !broadcast {
        if let Some(cp) = gate::im_counterpart(c.api, token, channel_id, cookie).filter(|cp| !cp.is_empty() && *cp != asker_user_id) {
            audience.push(cp);
        }
    }
    ReadBack { text, parsed, audience, broadcast, asker_user_id, asker_bot_id }
}

/// cmdAskWaitFor: collect the answer to a question already posted.
pub fn cmd_ask_wait_for(c: &Ctx, token: &str, a: &WaitForArgs) -> Result<(), Stop> {
    let cookie = a.cookie.as_deref();
    let Some((channel_id, ts, thread_ts)) = locate(&a.link) else {
        die(&format!("Error: --waitFor needs the permalink of a question (or 'C…:1700000000.000100').\n  Got: {}", strip_terminal_controls(&a.link)), EXIT_ERROR);
    };
    let Some(msg) = fetch_at(c, token, &channel_id, &ts, thread_ts.as_deref(), cookie)? else {
        die(&format!("Error: message not found: {}", strip_terminal_controls(&a.link)), EXIT_ERROR);
    };
    let q = read_back(c, token, &channel_id, &msg, cookie);
    let after = a.after.as_deref();
    match &q.parsed {
        AskParsed::Other => die(
            &format!(
                "Error: this cannot be read as a `slack ask` question.\n  Reason: {}\n  {}\n  (the pressed reactions are still there: check with slack read '{}')",
                super::model::ask_explain_reject(&q.text),
                strip_terminal_controls(&a.link),
                strip_terminal_controls(&a.link)
            ),
            EXIT_ERROR,
        ),
        AskParsed::Void { reason, superseded_by, .. } => {
            report_void(reason, superseded_by.as_deref(), &a.link);
            if a.json {
                let mut r = Emit::new("void", next_cursor(&[Some(&ts), after]));
                r.reason = Some(reason.clone());
                r.superseded_by = superseded_by.clone();
                emit(c, token, true, &a.link, a.as_bot, cookie, &r);
            }
            out::exit(EXIT_VOID);
        }
        AskParsed::Resolved { question, answer } => {
            out::err(&format!("✓ Answered: {}", strip_terminal_controls(question)));
            let edited_ts = gate::string(js::get(Some(&msg), "edited"), "ts").map(str::to_string);
            let how = ask_resolved_how(&q.text);
            if how.ns.is_some() {
                // A multi-select reply: matching it is the TypeScript's job.
                return Err(Stop::HandBack);
            }
            let mut skipped = false;
            let n_re = match how.n {
                Some(n) if n > 1000.0 => return Err(Stop::HandBack),
                Some(n) => Some(jsre::Re::new(&format!("^[(（]?{}(?![0-9])", js::num_to_string(n)), "").map_err(|_| Stop::HandBack)?),
                None => None,
            };
            let is_answer_reply = |m: &Value| -> Result<bool, Stop> {
                if skipped || !how.by_reply {
                    return Ok(false);
                }
                if let Some(e) = &edited_ts {
                    if ts_num(m) > js::string_to_number(e) {
                        return Ok(false);
                    }
                }
                let t = js::trim(gate::string(Some(m), "text").unwrap_or("")).to_string();
                let hit = t == *answer
                    || match (&n_re, how.n) {
                        (Some(re), Some(n)) => re.test(&t) || ask_reply_picked(&t, answer, n as usize).map_err(|_| Stop::HandBack)?,
                        _ => false,
                    };
                if hit {
                    skipped = true;
                }
                Ok(hit)
            };
            let mut notes = Vec::new();
            if !q.audience.is_empty() || q.broadcast {
                let rc = js::to_number(js::get(Some(&msg), "reply_count"));
                notes = collect_notes(
                    c,
                    token,
                    &NoteScope {
                        channel_id: &channel_id,
                        ts: &ts,
                        thread_parent_ts: thread_ts.as_deref(),
                        thread_only: thread_ts.is_some() || !channel_id.starts_with('D'),
                        reply_count: Some(if rc.is_nan() { 0.0 } else { rc }),
                        who: Audience { asker_user_id: &q.asker_user_id, audience: &q.audience, broadcast: q.broadcast },
                        asker_user_id: &q.asker_user_id,
                        asker_bot_id: &q.asker_bot_id,
                        cookie,
                    },
                    after,
                    is_answer_reply,
                )?;
            }
            let mut tss: Vec<Option<&str>> = vec![Some(&ts), after];
            tss.extend(notes.iter().map(|n| Some(n.ts.as_str())));
            let mut r = Emit::new("answered", next_cursor(&tss));
            r.answer = Some(answer.clone());
            r.notes = notes;
            emit(c, token, a.json, &a.link, a.as_bot, cookie, &r);
            mark_ask_collected(c.cfg, &channel_id, &ts, answer, &r.cursor);
            Ok(())
        }
        AskParsed::Open(p) => {
            if p.multi {
                // Collecting a multi-select answer is not ported yet.
                return Err(Stop::HandBack);
            }
            if q.audience.is_empty() && !q.broadcast {
                die(&format!("Error: this question is addressed to nobody, so valid answerers cannot be determined: {}", strip_terminal_controls(&a.link)), EXIT_ERROR);
            }
            if a.timeout > 0.0 {
                // `${args.timeout}s`: this one was left as seconds.
                out::err(&format!("  Waiting for an answer (up to {}s)… Ctrl-C to stop", js::num_to_string(a.timeout)));
            }
            let ctx = WaitCtx {
                channel_id: channel_id.clone(),
                ts_v: json!(ts),
                ts,
                thread_parent_ts: thread_ts,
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
                timeout: a.timeout,
                cookie: a.cookie.clone(),
                shown: a.link.clone(),
                as_bot: a.as_bot,
                after: a.after.clone(),
                json: a.json,
                explain_exit: a.explain_exit,
                explain: p.explain,
            };
            ask_wait_for_answer(c, token, &ctx)
        }
    }
}
