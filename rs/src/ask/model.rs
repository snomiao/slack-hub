//! ts/ask.ts: the `ask` message format, builder and parser in one place, as
//! there. `ask` keeps no local record of a question, so the posted body is a
//! wire format: `ask_parse_message` reads back what `ask_build_text` wrote,
//! and the ✅ (`ask_build_resolved_text`) and 🚫 (`ask_build_void_text`)
//! rewrites. The words come from the language packs (rs/src/locales.rs):
//! [`Copies`] is ts/ask.ts's `ASK_COPY`, read from them once per command.
//!
//! Pure functions over text: no request is made here. Where the
//! TypeScript's answer depends on its runtime's Unicode tables (NFKC and
//! `toLowerCase` in `ask_match_choice`), they are read as bun's ICU reads
//! them: a code point bun's Unicode leaves unassigned stays as it is.

use crate::config::HandBack;
use crate::jsre::{self, Re};
use crate::js;
use crate::locales::{fill, Packs};
use std::cell::RefCell;
use std::rc::Rc;

/// ASK_KEYCAPS: answer order, by Slack name and glyph.
pub const ASK_KEYCAPS: [(&str, &str); 10] = [
    ("one", "1\u{FE0F}\u{20E3}"),
    ("two", "2\u{FE0F}\u{20E3}"),
    ("three", "3\u{FE0F}\u{20E3}"),
    ("four", "4\u{FE0F}\u{20E3}"),
    ("five", "5\u{FE0F}\u{20E3}"),
    ("six", "6\u{FE0F}\u{20E3}"),
    ("seven", "7\u{FE0F}\u{20E3}"),
    ("eight", "8\u{FE0F}\u{20E3}"),
    ("nine", "9\u{FE0F}\u{20E3}"),
    ("keycap_ten", "\u{1F51F}"),
];
pub const ASK_MAX_REACTION_CHOICES: usize = ASK_KEYCAPS.len();

/// The marker that says "this message is an `ask`" (❓).
pub const ASK_MARKER: &str = "question";
pub const ASK_MARKER_PREFIX: &str = ":question: ";
/// The "other" pill (➕).
pub const ASK_OTHER_MARKER: &str = "heavy_plus_sign";
pub const ASK_OTHER_PREFIX: &str = ":heavy_plus_sign: ";
/// Every reaction that means "other" on some open pill: ➕ now, ❓ before.
pub const ASK_OTHER_MARKERS: [&str; 2] = [ASK_OTHER_MARKER, ASK_MARKER];
/// The "explain" pill (ℹ️).
pub const ASK_EXPLAIN_MARKER: &str = "information_source";
pub const ASK_EXPLAIN_PREFIX: &str = ":information_source: ";
/// What `markResolved` stamps on a settled question (✅).
pub const ASK_RESOLVED_MARKER: &str = "white_check_mark";
pub const ASK_RESOLVED_PREFIX: &str = ":white_check_mark: ";
/// What `--void` stamps on a question that no longer takes answers (🚫).
pub const ASK_VOID_MARKER: &str = "no_entry_sign";
pub const ASK_VOID_PREFIX: &str = ":no_entry_sign: ";

const INVALID_SUFFIX: &str = "_";

/// ASK_LANGS: the languages there is copy for, in the order the parser tries them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lang {
    Ja,
    En,
}

pub const ASK_LANGS: [Lang; 2] = [Lang::Ja, Lang::En];

impl Lang {
    pub fn as_str(self) -> &'static str {
        match self {
            Lang::Ja => "ja",
            Lang::En => "en",
        }
    }

    /// `(ASK_LANGS as readonly string[]).includes(v)`.
    pub fn of(v: &str) -> Option<Lang> {
        ASK_LANGS.into_iter().find(|l| l.as_str() == v)
    }
}

/// AskLangSource: where the language came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LangSource {
    Flag,
    Env,
    Readers,
    Content,
    System,
    Default,
}

impl LangSource {
    /// The words the confirm gate names it with.
    pub fn label(self) -> &'static str {
        match self {
            LangSource::Flag => "--lang",
            LangSource::Env => "SLACK_HUB_LANG",
            LangSource::Readers => "answerers' Slack locale",
            LangSource::Content => "the question's text",
            LangSource::System => "system locale",
            LangSource::Default => "default",
        }
    }
}

/// One language's copy (AskCopy), as askCopyOf reads it from the packs.
/// The functions of AskCopy keep their templates and fill them when called:
/// a template the packs do not hold is an error only then, as there.
#[derive(Clone, Debug, PartialEq)]
pub struct AskCopy {
    pub instruction_reaction_thread: String,
    pub instruction_reaction_here: String,
    pub instruction_text_thread: String,
    pub instruction_text_here: String,
    pub overflow_note: String,
    pub other_thread: String,
    pub other_here: String,
    pub explain_line: String,
    pub explain_note: String,
    pub invalid_prefix: String,
    answered_via: Result<String, String>,
    how_reaction: Result<String, String>,
    pub how_reply: String,
    how_reply_n: Result<String, String>,
    void_stamp: Result<String, String>,
    superseded_by: Result<String, String>,
}

/// A template the packs could not give: the TypeScript throws where it is
/// filled; this port says so plainly and stops.
fn template(t: &Result<String, String>) -> &str {
    match t {
        Ok(t) => t,
        Err(e) => broken_pack(e),
    }
}

/// A language pack the copy cannot be read from: `slack: <why>`, exit 1.
pub fn broken_pack(why: &str) -> ! {
    crate::out::err(&format!("slack: {why}"));
    crate::out::exit(1)
}

impl AskCopy {
    /// askCopyOf: the strings now (an error when one cannot be read, which
    /// the TypeScript meets as it loads), the templates when filled.
    fn load(packs: &Packs, lang: Lang) -> Result<AskCopy, String> {
        let raw = |key: &str| packs.ask_raw(lang.as_str(), key);
        let s = |key: &str| raw(key).map(|r| fill(&r, &[]));
        Ok(AskCopy {
            instruction_reaction_thread: s("instructionReactionThread")?,
            instruction_reaction_here: s("instructionReactionHere")?,
            instruction_text_thread: s("instructionTextThread")?,
            instruction_text_here: s("instructionTextHere")?,
            overflow_note: s("overflowNote")?,
            other_thread: format!("{ASK_OTHER_PREFIX}{}", s("otherThread")?),
            other_here: format!("{ASK_OTHER_PREFIX}{}", s("otherHere")?),
            explain_line: format!("{ASK_EXPLAIN_PREFIX}{}", s("explainLine")?),
            explain_note: format!("{ASK_EXPLAIN_PREFIX}{}", s("explainNote")?),
            invalid_prefix: s("invalidPrefix")?,
            answered_via: raw("answeredVia"),
            how_reaction: raw("howReaction"),
            how_reply: s("howReply")?,
            how_reply_n: raw("howReplyN"),
            void_stamp: raw("voidStamp"),
            superseded_by: raw("supersededBy"),
        })
    }

    /// The four instruction lines, in the order the TypeScript lists them.
    fn instructions(&self) -> [&str; 4] {
        [&self.instruction_reaction_thread, &self.instruction_reaction_here, &self.instruction_text_thread, &self.instruction_text_here]
    }

    /// `answeredVia(how, who)`.
    pub fn answered_via(&self, how: &str, who: &str) -> String {
        let who = if who.is_empty() { String::new() } else { format!(" ({who})") };
        fill(template(&self.answered_via), &[("how", how.to_string()), ("who", who)])
    }

    /// `howReaction(glyph)`.
    pub fn how_reaction(&self, glyph: &str) -> String {
        fill(template(&self.how_reaction), &[("glyph", glyph.to_string())])
    }

    /// `howReplyN(n)`.
    pub fn how_reply_n(&self, n: usize) -> String {
        fill(template(&self.how_reply_n), &[("n", n.to_string())])
    }

    /// `voidStamp(reason)`.
    pub fn void_stamp(&self, reason: &str) -> String {
        let reason = if reason.is_empty() { String::new() } else { format!(": {reason}") };
        fill(template(&self.void_stamp), &[("reason", reason)])
    }

    /// `supersededBy(link)`.
    pub fn superseded_by(&self, link: &str) -> String {
        fill(template(&self.superseded_by), &[("link", link.to_string())])
    }
}

/// Both languages' copy, and when their packs were read.
struct Loaded {
    stamp: Vec<Option<f64>>,
    ja: Rc<AskCopy>,
    en: Rc<AskCopy>,
}

/// ASK_COPY: every language's copy, read from the packs again whenever one
/// of their files changed (ts/locales.ts caches a pack by its mtime, and
/// ASK_COPY's getters read it on every access), so a pack edited during a
/// long `--wait` or `--watch` takes effect on the next look.
pub struct Copies {
    packs: Packs,
    loaded: RefCell<Loaded>,
    /// ASK_LEGACY_OTHER_LINES, which the TypeScript computes once, as it loads.
    legacy: Vec<String>,
}

const LANGS: [&str; 2] = ["ja", "en"];

impl Copies {
    /// The copy as the packs have it now; `Err` is why a pack cannot give it.
    pub fn read(packs: &Packs) -> Result<Copies, String> {
        let stamp = packs.stamp(&LANGS);
        let (ja, en) = (Rc::new(AskCopy::load(packs, Lang::Ja)?), Rc::new(AskCopy::load(packs, Lang::En)?));
        let legacy = [&ja, &en]
            .iter()
            .flat_map(|c| [&c.other_thread, &c.other_here].map(|s| format!("{ASK_MARKER_PREFIX}{}", &s[ASK_OTHER_PREFIX.len()..])))
            .collect();
        Ok(Copies { packs: packs.clone(), loaded: RefCell::new(Loaded { stamp, ja, en }), legacy })
    }

    /// `read`, a pack that cannot give the copy ending the command as the
    /// TypeScript's load does (in plain words).
    pub fn new(packs: &Packs) -> Copies {
        Copies::read(packs).unwrap_or_else(|e| broken_pack(&e))
    }

    /// `new`, for the callers that still take a `Result`. Never `Err`.
    pub fn load(packs: &Packs) -> Result<Copies, HandBack> {
        Ok(Copies::new(packs))
    }

    /// `ASK_COPY[lang]`.
    pub fn of(&self, lang: Lang) -> Rc<AskCopy> {
        let stamp = self.packs.stamp(&LANGS);
        if stamp != self.loaded.borrow().stamp {
            let ja = AskCopy::load(&self.packs, Lang::Ja).unwrap_or_else(|e| broken_pack(&e));
            let en = AskCopy::load(&self.packs, Lang::En).unwrap_or_else(|e| broken_pack(&e));
            *self.loaded.borrow_mut() = Loaded { stamp, ja: Rc::new(ja), en: Rc::new(en) };
        }
        let l = self.loaded.borrow();
        match lang {
            Lang::Ja => l.ja.clone(),
            Lang::En => l.en.clone(),
        }
    }

    /// ASK_LEGACY_OTHER_LINES: the other lines pills posted before ➕ carried.
    fn legacy_other_lines(&self) -> Vec<String> {
        self.legacy.clone()
    }
}

// ─────────────────────────── text helpers ───────────────────────────

/// `lines[i]` with JavaScript's out-of-range `undefined`.
fn at<'a>(lines: &[&'a str], i: isize) -> Option<&'a str> {
    usize::try_from(i).ok().and_then(|i| lines.get(i).copied())
}

/// A regex this module was written with; it always compiles.
fn re(source: &str, flags: &str) -> Re {
    Re::new(source, flags).expect("a regex of ts/ask.ts")
}

/// `s.replace(/^\*/, "").replace(/\*$/, "")`.
fn strip_stars(s: &str) -> &str {
    let s = s.strip_prefix('*').unwrap_or(s);
    s.strip_suffix('*').unwrap_or(s)
}

/// askLangOfLocale: `ja-JP`, `ja_JP.UTF-8`, `en` → the language there is copy
/// for. Only `ja`/`en` and `_ . - @` decide, all ASCII, and no other
/// character lower-cases to one of them, so ASCII lower case is exact here.
pub fn ask_lang_of_locale(locale: Option<&str>) -> Option<Lang> {
    let v = locale.unwrap_or("").to_ascii_lowercase();
    ASK_LANGS.into_iter().find(|l| {
        let l = l.as_str();
        v == l || (v.starts_with(l) && v[l.len()..].starts_with(['_', '.', '-', '@']))
    })
}

/// askDetectLang: kana or kanji → `ja`; Latin letters (and neither) → `en`.
pub fn ask_detect_lang(text: &str) -> Option<Lang> {
    let words = re(r"<[^>\s]*>", "g").replace_all_str(text, " ");
    let words = re(r"https?:\/\/\S+", "g").replace_all_str(&words, " ");
    let words = re(r":[a-z0-9_+-]+:", "g").replace_all_str(&words, " ");
    if re(r"[\p{Script=Hiragana}\p{Script=Katakana}\p{Script=Han}]", "u").test(&words) {
        return Some(Lang::Ja);
    }
    if re(r"\p{Script=Latin}", "u").test(&words) {
        return Some(Lang::En);
    }
    None
}

/// askResolveLang: `--lang`, else `SLACK_HUB_LANG` (`env_lang`), else the
/// readers' locales when they agree, else the content, else the system
/// locale (`LC_ALL || LC_MESSAGES || LANG`, as `sys_locale`), else `en`.
/// `None`: the flag or the variable names no language there is copy for.
pub fn ask_resolve_lang(flag: Option<&str>, env_lang: Option<&str>, reader_locales: &[Option<String>], content: &[&str], sys_locale: Option<&str>) -> Option<(Lang, LangSource)> {
    for (raw, source) in [(flag, LangSource::Flag), (env_lang, LangSource::Env)] {
        let Some(raw) = raw else { continue };
        if js::trim(raw).is_empty() {
            continue;
        }
        // Lower-cased only to compare with `ja`/`en`: ASCII is exact for that.
        return Lang::of(&js::trim(raw).to_ascii_lowercase()).map(|l| (l, source));
    }
    let readers: Vec<Option<Lang>> = reader_locales.iter().map(|l| ask_lang_of_locale(l.as_deref())).collect();
    if let Some(Some(first)) = readers.first() {
        if readers.iter().all(|l| *l == Some(*first)) {
            return Some((*first, LangSource::Readers));
        }
    }
    if let Some(l) = ask_detect_lang(&content.join("\n")) {
        return Some((l, LangSource::Content));
    }
    if let Some(l) = ask_lang_of_locale(sys_locale) {
        return Some((l, LangSource::System));
    }
    Some((Lang::En, LangSource::Default))
}

/// askFlatten (= pollFlatten): `s.replace(/\s*\n\s*/g, " ")` — every run of
/// whitespace that holds a line feed becomes one space.
pub fn ask_flatten(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut run = String::new();
    let flush = |run: &mut String, out: &mut String| {
        if run.contains('\n') {
            out.push(' ');
        } else {
            out.push_str(run);
        }
        run.clear();
    };
    for c in s.chars() {
        if js::is_space(c) {
            run.push(c);
        } else {
            flush(&mut run, &mut out);
            out.push(c);
        }
    }
    flush(&mut run, &mut out);
    out
}

/// askPill: how keycap `i` is written into the body (the shortcode).
pub fn ask_pill(i: usize) -> String {
    format!(":{}:", ASK_KEYCAPS[i].0)
}

/// askStripPill: the line less keycap `i` (either spelling) and its space,
/// `""` for the bare keycap, `None` when the line does not open with it.
fn ask_strip_pill(line: &str, i: usize) -> Option<String> {
    for pre in [ask_pill(i), ASK_KEYCAPS[i].1.to_string()] {
        if let Some(rest) = line.strip_prefix(&format!("{pre} ")) {
            return Some(rest.to_string());
        }
        if line == pre {
            return Some(String::new());
        }
    }
    None
}

/// askIsPillLine.
fn ask_is_pill_line(line: &str) -> bool {
    (0..ASK_KEYCAPS.len()).any(|i| ask_strip_pill(line, i).is_some())
}

/// askOtherLineMarker: ➕ or ❓ when the line is an "other" line.
fn ask_other_line_marker(line: Option<&str>) -> Option<&'static str> {
    let line = line?;
    if line.starts_with(ASK_OTHER_PREFIX) || line.starts_with("➕ ") {
        return Some(ASK_OTHER_MARKER);
    }
    if line.starts_with(ASK_MARKER_PREFIX) || line.starts_with("❓ ") {
        return Some(ASK_MARKER);
    }
    None
}

const INFO_GLYPH_SPACE: &str = "\u{2139}\u{FE0F} ";

/// askIsExplainLine.
fn ask_is_explain_line(line: Option<&str>) -> bool {
    line.is_some_and(|l| l.starts_with(ASK_EXPLAIN_PREFIX) || l.starts_with(INFO_GLYPH_SPACE))
}

/// askIsExplainCopy: this language's explain line as written.
fn ask_is_explain_copy(line: Option<&str>, c: &AskCopy) -> bool {
    let Some(line) = line else { return false };
    match line.strip_prefix(INFO_GLYPH_SPACE) {
        Some(rest) => format!("{ASK_EXPLAIN_PREFIX}{rest}") == c.explain_line,
        None => line == c.explain_line,
    }
}

/// invalidLang: the language whose invalid-ballot prefix the line opens with.
fn invalid_lang(copies: &Copies, line: Option<&str>) -> Option<Lang> {
    let line = line.filter(|l| l.ends_with(INVALID_SUFFIX))?;
    ASK_LANGS.into_iter().find(|&l| line.starts_with(&copies.of(l).invalid_prefix))
}

/// isInvalidNotice.
pub fn is_invalid_notice(copies: &Copies, line: Option<&str>) -> bool {
    invalid_lang(copies, line).is_some()
}

/// readInvalidNotice: the IDs the invalid-ballot line names, or none.
pub fn read_invalid_notice(copies: &Copies, text: &str) -> Vec<String> {
    let lines: Vec<&str> = text.split('\n').collect();
    let line = at(&lines, lines.len() as isize - 2);
    if invalid_lang(copies, line).is_none() {
        return Vec::new();
    }
    let line = line.unwrap_or("");
    let u = jsre::utf16(line);
    re(r"<@([UW][A-Z0-9]+)>", "g").all(&u).iter().filter_map(|m| m.text(&u, 1)).collect()
}

/// applyInvalidNotice: the notice inserted, replaced or removed so that it
/// names `invalid`, directly above the last line.
pub fn apply_invalid_notice(copies: &Copies, text: &str, invalid: &[String], lang: Lang) -> String {
    let mut lines: Vec<String> = text.split('\n').map(str::to_string).collect();
    if lines.len() < 2 {
        return text.to_string();
    }
    if !read_invalid_notice(copies, text).is_empty() {
        let at = lines.len() - 2;
        lines.remove(at);
    }
    if !invalid.is_empty() {
        let tags: Vec<String> = invalid.iter().map(|u| format!("<@{u}>")).collect();
        let at = lines.len() - 1;
        lines.insert(at, format!("{}{}{INVALID_SUFFIX}", copies.of(lang).invalid_prefix, tags.join(", ")));
    }
    lines.join("\n")
}

/// askIsExplainNote: the thread note `--wait` posts when ℹ️ is pressed.
pub fn ask_is_explain_note(copies: &Copies, text: Option<&str>) -> bool {
    text.is_some_and(|t| ASK_LANGS.iter().any(|&l| copies.of(l).explain_note == js::trim(t)))
}

// ─────────────────────────── builders ───────────────────────────

/// askBuildText: the question body.
#[allow(clippy::too_many_arguments)]
pub fn ask_build_text(copies: &Copies, question: &str, body: &str, reactable: &[String], overflow: &[String], thread_only: bool, lang: Lang, explain: bool) -> String {
    let c = copies.of(lang);
    let mut lines: Vec<String> = vec![format!("{ASK_MARKER_PREFIX}*{question}*")];
    if !body.is_empty() {
        lines.push(String::new());
        lines.push(body.to_string());
    }
    if !reactable.is_empty() {
        lines.push(String::new());
        lines.extend(reactable.iter().enumerate().map(|(i, s)| format!("{} {}", ask_pill(i), ask_flatten(s))));
        lines.push(if thread_only { c.other_thread.clone() } else { c.other_here.clone() });
        if explain {
            lines.push(c.explain_line.clone());
        }
        if !overflow.is_empty() {
            lines.push(String::new());
            lines.extend(overflow.iter().enumerate().map(|(i, s)| format!("({}) {}", i + 11, ask_flatten(s))));
            lines.push(c.overflow_note.clone());
        }
        lines.push(String::new());
        lines.push(if thread_only { c.instruction_reaction_thread.clone() } else { c.instruction_reaction_here.clone() });
    } else {
        lines.push(String::new());
        if explain {
            lines.push(c.explain_line.clone());
            lines.push(String::new());
        }
        lines.push(if thread_only { c.instruction_text_thread.clone() } else { c.instruction_text_here.clone() });
    }
    lines.join("\n")
}

/// AskFound: an answer, how it came, from whom; `ts` when it is a reply,
/// `choice` (1-based) when it picked an option.
#[derive(Clone, Debug, PartialEq)]
pub struct AskFound {
    pub answer: String,
    pub how: String,
    pub who: Option<String>,
    pub ts: Option<String>,
    pub choice: Option<usize>,
}

/// What a ✅ rewrite keeps from the open message (askResolvedKeep).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Keep {
    pub body: Option<String>,
    pub chosen_line: Option<String>,
}

/// askBuildResolvedText.
pub fn ask_build_resolved_text(copies: &Copies, question: &str, found: &AskFound, who: &str, lang: Lang, keep: Option<&Keep>) -> String {
    let quoted: Vec<String> = found.answer.split('\n').map(|l| format!("> {l}")).collect();
    let mut out = format!("{ASK_RESOLVED_PREFIX}*{question}*\n{}\n\n{}", copies.of(lang).answered_via(&found.how, who), quoted.join("\n"));
    if let Some(k) = keep {
        if let Some(b) = k.body.as_deref().filter(|b| !b.is_empty()) {
            out.push_str(&format!("\n\n{b}"));
        }
        if let Some(l) = k.chosen_line.as_deref().filter(|l| !l.is_empty()) {
            out.push_str(&format!("\n\n{l}"));
        }
    }
    out
}

/// askResolvedKeep: the open message's body and the chosen option's line.
pub fn ask_resolved_keep(copies: &Copies, open_text: &str, choice: Option<usize>) -> Option<Keep> {
    let AskParsed::Open(p) = ask_parse_message(copies, open_text) else { return None };
    let mut keep = Keep::default();
    if !p.body.is_empty() {
        keep.body = Some(p.body.clone());
    }
    if let Some(choice) = choice.filter(|&c| c >= 1) {
        if choice <= p.reactable.len() {
            keep.chosen_line = Some(format!("{} {}", ask_pill(choice - 1), ask_flatten(&p.reactable[choice - 1])));
        } else if choice > ASK_MAX_REACTION_CHOICES && choice - ASK_MAX_REACTION_CHOICES <= p.overflow.len() {
            keep.chosen_line = Some(format!("({choice}) {}", ask_flatten(&p.overflow[choice - ASK_MAX_REACTION_CHOICES - 1])));
        }
    }
    (keep.body.is_some() || keep.chosen_line.is_some()).then_some(keep)
}

/// askBuildVoidText.
pub fn ask_build_void_text(copies: &Copies, question: &str, reason: &str, lang: Lang, body: Option<&str>, superseded_by: Option<&str>) -> String {
    let c = copies.of(lang);
    let mut out = format!("{ASK_VOID_PREFIX}*{question}*\n{}", c.void_stamp(&ask_flatten(js::trim(reason))));
    if let Some(s) = superseded_by.filter(|s| !s.is_empty()) {
        out.push_str(&format!("\n{}", c.superseded_by(s)));
    }
    if let Some(b) = body.filter(|b| !b.is_empty()) {
        out.push_str(&format!("\n\n{b}"));
    }
    out
}

/// askSalvageUnreadable: the question and the rest of an ask whose layout no
/// longer parses, when it still carries one of the instructions verbatim.
/// A pack line that is empty splits every UTF-16 code unit apart
/// (`split("")`), as there.
pub fn ask_salvage_unreadable(copies: &Copies, text: &str) -> Option<(String, String)> {
    let Some(rest) = text.strip_prefix(ASK_MARKER_PREFIX) else { return None };
    let u = jsre::utf16(rest);
    let Some(m) = re(r"^\*([\s\S]+?)\*(?=\s|$)", "").exec(&u, 0) else { return None };
    let question = m.text(&u, 1).unwrap_or_default();
    let mut body = String::from_utf16_lossy(&u[m.end..]);
    let legacy = copies.legacy_other_lines();
    let mut was_ask = false;
    for l in ASK_LANGS {
        let c = copies.of(l);
        for instr in c.instructions() {
            if body.contains(instr) {
                was_ask = true;
            }
        }
        let mut fixed: Vec<&str> = c.instructions().to_vec();
        fixed.extend([c.overflow_note.as_str(), &c.other_thread, &c.other_here]);
        fixed.extend(legacy.iter().map(String::as_str));
        fixed.push(&c.explain_line);
        for f in fixed {
            body = if f.is_empty() {
                // `split("").join(" ")`: every code unit, a lone surrogate
                // half read back as U+FFFD.
                let units: Vec<u16> = body.encode_utf16().collect();
                let spaced: Vec<u16> = units.iter().enumerate().flat_map(|(i, u)| if i == 0 { vec![*u] } else { vec![0x20, *u] }).collect();
                String::from_utf16_lossy(&spaced)
            } else {
                body.split(f).collect::<Vec<_>>().join(" ")
            };
        }
        if let Some(at) = body.find(&c.invalid_prefix) {
            let from = at + c.invalid_prefix.len();
            let tail = match body[from..].find(INVALID_SUFFIX) {
                Some(end) => body[from + end + INVALID_SUFFIX.len()..].to_string(),
                None => String::new(),
            };
            body = format!("{} {tail}", &body[..at]);
        }
    }
    if !was_ask {
        return None;
    }
    let body = re(r"[ \t]{3,}", "g").replace_all_str(&body, "  ");
    Some((question, js::trim(&body).to_string()))
}

/// askResolvedStampIndex: the ✅ body's stamp line, found by its shape.
fn ask_resolved_stamp_index(lines: &[&str]) -> isize {
    if !lines.first().is_some_and(|l| l.starts_with(ASK_RESOLVED_PREFIX)) {
        return -1;
    }
    let quoted = |l: Option<&str>| l.is_some_and(|l| !l.is_empty() && (l.starts_with("> ") || l.starts_with("&gt; ")));
    let mut i = 1;
    while i + 2 < lines.len() {
        let l = lines[i];
        if l.len() > 1 && l.starts_with('_') && l.ends_with('_') && lines[i + 1].is_empty() && quoted(Some(lines[i + 2])) {
            return i as isize;
        }
        i += 1;
    }
    -1
}

/// askResolvedHow: whether a ✅ question was answered by a reply, and the
/// number it picked (`Number("…")` of the digits).
#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedHow {
    pub by_reply: bool,
    pub n: Option<f64>,
}

pub fn ask_resolved_how(text: &str) -> ResolvedHow {
    let lines: Vec<&str> = text.split('\n').collect();
    let at = ask_resolved_stamp_index(&lines);
    let stamp = if at > 0 { lines[at as usize] } else { lines.get(1).copied().unwrap_or("") };
    let u = jsre::utf16(stamp);
    match re(r"^_(?:返信|Answered by reply)(?: \((\d+)\))?", "").exec(&u, 0) {
        None => ResolvedHow { by_reply: false, n: None },
        Some(m) => ResolvedHow { by_reply: true, n: m.text(&u, 1).filter(|d| !d.is_empty()).map(|d| js::string_to_number(&d)) },
    }
}

/// askDecodeEntities.
fn ask_decode_entities(s: &str) -> String {
    s.replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&")
}

/// The open question as read back.
#[derive(Clone, Debug, PartialEq)]
pub struct Open {
    pub question: String,
    pub body: String,
    pub reactable: Vec<String>,
    pub overflow: Vec<String>,
    pub thread_only: bool,
    pub lang: Lang,
    pub explain: bool,
}

/// AskParsed.
#[derive(Clone, Debug, PartialEq)]
pub enum AskParsed {
    Open(Open),
    Resolved { question: String, answer: String },
    Void { question: String, reason: String, superseded_by: Option<String> },
    Other,
}

impl AskParsed {
    /// `.kind`: "open", "resolved", "void" or "other".
    #[allow(dead_code)] // `edit` and `tick` use it
    pub fn kind(&self) -> &'static str {
        match self {
            AskParsed::Open(_) => "open",
            AskParsed::Resolved { .. } => "resolved",
            AskParsed::Void { .. } => "void",
            AskParsed::Other => "other",
        }
    }
}

/// askExplainReject: why `ask_parse_message` rejected a body.
pub fn ask_explain_reject(text: &str) -> &'static str {
    if js::trim(text).is_empty() {
        return "the message body is empty (it may be a bot post or an attachment-only message)";
    }
    let lines: Vec<&str> = text.split('\n').collect();
    let last = lines.last().copied().unwrap_or("");
    if text.starts_with(ASK_RESOLVED_PREFIX) {
        return "it is marked answered, but the quoted answer text is missing";
    }
    if !last.ends_with('_') {
        return "it does not end with the `ask` instructions line — this message was not posted by `slack ask`, or its text has been edited";
    }
    if !lines[0].starts_with(ASK_MARKER_PREFIX) && !lines[0].starts_with('*') {
        return "it does not start with the (bold) question — its text may have been edited";
    }
    "cannot read the list of choices — they are not numbered consecutively from 1, or the text has been edited"
}

/// Where the question's bold run ends: the first line closing the `*`
/// (`end`), or `None` when none does.
fn bold_end(lines: &[String]) -> Option<usize> {
    let mut end = 0;
    while end < lines.len() && !(lines[end].ends_with('*') && (end > 0 || lines[0].len() > 1)) {
        end += 1;
    }
    (end < lines.len()).then_some(end)
}

/// askParseMessage: an `ask` message read back out of Slack.
pub fn ask_parse_message(copies: &Copies, text: &str) -> AskParsed {
    let lines: Vec<&str> = text.split('\n').collect();
    let stamped = |prefix: &str| text.starts_with(&format!("{prefix}*")) && lines.iter().enumerate().any(|(i, l)| i > 0 && l.len() > 1 && l.starts_with('_') && l.ends_with('_'));

    if stamped(ASK_VOID_PREFIX) {
        let stamp_at = lines.iter().enumerate().position(|(i, l)| i > 0 && l.starts_with('_') && l.ends_with('_')).map_or(-1, |i| i as isize);
        let head = lines[..if stamp_at > 0 { stamp_at as usize } else { 1 }].join("\n");
        let question = ask_decode_entities(strip_stars(&head[ASK_VOID_PREFIX.len()..]));
        let (reason, link) = if stamp_at > 0 {
            let l = lines[stamp_at as usize];
            let l = l.strip_prefix('_').unwrap_or(l);
            let reason = l.strip_suffix('_').unwrap_or(l).to_string();
            let link = at(&lines, stamp_at + 1).and_then(|next| {
                let u = jsre::utf16(next);
                re(r"^↪ [^:：]*[:：] (.+)$", "").exec(&u, 0).and_then(|m| m.text(&u, 1))
            });
            (reason, link)
        } else {
            (String::new(), None)
        };
        return AskParsed::Void { question, reason, superseded_by: link.filter(|l| !l.is_empty()) };
    }
    if re(r"^【[^】]*(?:作废|作廢|superseded|void)[^】]*】", "i").test(lines[0]) {
        let u = jsre::utf16(text);
        if let Some(m) = re(r":question: \*([^\n]*?)\*", "").exec(&u, 0) {
            return AskParsed::Void { question: ask_decode_entities(&m.text(&u, 1).unwrap_or_default()), reason: ask_decode_entities(lines[0]), superseded_by: None };
        }
    }

    if stamped(ASK_RESOLVED_PREFIX) {
        let unquote = |l: &str| -> Option<String> { l.strip_prefix("> ").or_else(|| l.strip_prefix("&gt; ")).map(str::to_string) };
        let stamp_at = ask_resolved_stamp_index(&lines);
        let answer_lines: Vec<String> = if stamp_at > 0 {
            lines[stamp_at as usize + 2..].iter().map_while(|l| unquote(l)).collect()
        } else {
            lines.iter().filter_map(|l| unquote(l)).collect()
        };
        let head = lines[..if stamp_at > 0 { stamp_at as usize } else { 1 }].join("\n");
        let question = ask_decode_entities(strip_stars(&head[ASK_RESOLVED_PREFIX.len()..]));
        let answer = answer_lines.iter().map(|l| ask_decode_entities(l)).collect::<Vec<_>>().join("\n");
        if answer.is_empty() {
            return AskParsed::Other;
        }
        return AskParsed::Resolved { question, answer };
    }

    let last = lines.last().copied().unwrap_or("");
    let Some(lang) = ASK_LANGS.into_iter().find(|&l| copies.of(l).instructions().contains(&last)) else { return AskParsed::Other };
    let c = copies.of(lang);
    let thread_only = last == c.instruction_reaction_thread || last == c.instruction_text_thread;
    let has_choices = last == c.instruction_reaction_thread || last == c.instruction_reaction_here;

    let mut lines: Vec<String> = lines.iter().map(|l| l.to_string()).collect();
    if let Some(rest) = lines[0].strip_prefix(ASK_MARKER_PREFIX) {
        lines[0] = rest.to_string();
    }
    if !lines[0].starts_with('*') {
        return AskParsed::Other;
    }
    let Some(end) = bold_end(&lines) else { return AskParsed::Other };
    let question = strip_stars(&lines[..=end].join("\n")).to_string();
    let view: Vec<&str> = lines.iter().map(String::as_str).collect();
    let line = |i: isize| at(&view, i);

    let mut reactable = Vec::new();
    let mut overflow: Vec<String> = Vec::new();
    let mut body_end = view.len() as isize - 1;
    if is_invalid_notice(copies, line(body_end - 1)) {
        body_end -= 1;
    }
    let mut explain = false;
    if has_choices {
        let mut i = view.len() as isize - 2;
        if is_invalid_notice(copies, line(i)) {
            i -= 1;
        }
        if line(i) != Some("") {
            return AskParsed::Other;
        }
        i -= 1;
        if line(i) == Some(c.overflow_note.as_str()) {
            i -= 1;
            let numbered = re(r"^\(\d+\) ", "");
            while let Some(l) = line(i).filter(|l| numbered.test(l)) {
                let rest = &l[l.find(") ").map_or(0, |p| p + 2)..];
                overflow.insert(0, rest.to_string());
                i -= 1;
            }
            if line(i) != Some("") {
                return AskParsed::Other;
            }
            i -= 1;
        }
        if ask_is_explain_line(line(i)) {
            explain = true;
            i -= 1;
        }
        if ask_other_line_marker(line(i)).is_some() {
            i -= 1;
        }
        let mut raw: Vec<&str> = Vec::new();
        while let Some(l) = line(i) {
            if !ask_is_pill_line(l) {
                break;
            }
            raw.insert(0, l);
            i -= 1;
        }
        if raw.is_empty() || raw.len() > ASK_MAX_REACTION_CHOICES {
            return AskParsed::Other;
        }
        for (k, r) in raw.iter().enumerate() {
            match ask_strip_pill(r, k) {
                Some(rest) => reactable.push(rest),
                None => return AskParsed::Other,
            }
        }
        if line(i) != Some("") {
            return AskParsed::Other;
        }
        if i < end as isize + 1 {
            return AskParsed::Other;
        }
        body_end = i;
        for (n, o) in overflow.iter().enumerate() {
            let want = format!("({}) {o}", n + 11);
            if !view.contains(&want.as_str()) {
                return AskParsed::Other;
            }
        }
    } else if line(body_end - 1) == Some("") && ask_is_explain_copy(line(body_end - 2), &c) && line(body_end - 3) == Some("") && body_end - 3 >= end as isize {
        explain = true;
        body_end -= 2;
    }

    let from = (end + 1).min(view.len());
    let to = usize::try_from(body_end).unwrap_or(0).max(from).min(view.len());
    let body = view[from..to].join("\n");
    let body = body.trim_start_matches('\n').trim_end_matches('\n').to_string();
    AskParsed::Open(Open { question, body, reactable, overflow, thread_only, lang, explain })
}

/// askSeedMarker: the marker reaction an open question was seeded with (➕,
/// or ❓), read from the line under its last pill; `None` when the text is
/// not an open ask.
pub fn ask_seed_marker(copies: &Copies, text: &str) -> Option<&'static str> {
    let AskParsed::Open(p) = ask_parse_message(copies, text) else { return None };
    if p.reactable.is_empty() {
        return Some(ASK_MARKER);
    }
    let lines: Vec<&str> = text.split('\n').collect();
    let last = ask_pill(p.reactable.len() - 1);
    let k = ASK_KEYCAPS[p.reactable.len() - 1].1;
    let found = lines.iter().rposition(|l| l.starts_with(&format!("{last} ")) || *l == last || l.starts_with(&format!("{k} ")) || *l == k);
    Some(found.and_then(|i| ask_other_line_marker(lines.get(i + 1).copied())).unwrap_or(ASK_MARKER))
}

// ─────────────────────────── matching a reply ───────────────────────────

/// AskChoiceMatch.
#[derive(Clone, Debug, PartialEq)]
pub enum ChoiceMatch {
    /// 1-based.
    Chosen(usize),
    None,
    Ambiguous(Vec<usize>),
}

/// `s.normalize("NFKC")` as bun's ICU gives it: a code point bun's Unicode
/// leaves unassigned (rs/src/unicode.rs) is a starter that nothing
/// decomposes or composes with, so it stays as it is and the runs between
/// such code points are normalized on their own.
pub fn nfkc(s: &str) -> String {
    let n = icu_normalizer::ComposingNormalizerBorrowed::new_nfkc();
    if s.chars().all(js::assigned) {
        return n.normalize(s).into_owned();
    }
    let mut out = String::with_capacity(s.len());
    let mut run = String::new();
    for c in s.chars() {
        if js::assigned(c) {
            run.push(c);
        } else {
            out.push_str(&n.normalize(&run));
            run.clear();
            out.push(c);
        }
    }
    out.push_str(&n.normalize(&run));
    out
}

/// askNormalizeChoice: NFKC, decoration off, brackets and one sentence mark
/// off each end, runs of space as one, lower case.
fn ask_normalize_choice(s: &str) -> String {
    let s = nfkc(s);
    let s: String = s.chars().filter(|c| !matches!(c, '*' | '_' | '`' | '~')).collect();
    let s = js::trim(&s);
    let open = |c: char| js::is_space(c) || matches!(c, '"' | '\'' | '`' | '「' | '『' | '（' | '(' | '[');
    let close = |c: char| js::is_space(c) || matches!(c, '"' | '\'' | '`' | '」' | '』' | '）' | ')' | ']' | '。' | '．' | '.' | '!' | '！' | '?' | '？' | '、' | ',');
    let s = s.trim_start_matches(open).trim_end_matches(close);
    let mut collapsed = String::with_capacity(s.len());
    let mut in_space = false;
    for c in s.chars() {
        if js::is_space(c) {
            if !in_space {
                collapsed.push(' ');
            }
            in_space = true;
        } else {
            collapsed.push(c);
            in_space = false;
        }
    }
    let t = js::trim(&collapsed);
    js::to_lower(t).unwrap_or_else(|| t.to_lowercase())
}

/// askReplyPicked: whether `reply` is the one that picked choice `n`:
/// askMatchChoice against `n` choices of which only the last is known. The
/// empty ones can be met only by a keycap or a number, both under 100, so
/// past 101 the answer is the same with 101 choices, the known one last
/// (the list the TypeScript makes is not made).
pub fn ask_reply_picked(reply: &str, answer: &str, n: usize) -> bool {
    let len = n.min(101);
    if len == 0 {
        return false;
    }
    let mut choices: Vec<String> = vec![String::new(); len];
    choices[len - 1] = answer.to_string();
    ask_match_choice(reply, &choices) == ChoiceMatch::Chosen(len)
}

/// askMatchChoice: did a reply pick one of `choices` (reactable and
/// overflow, in order)? Only an exact choice, a bare number, a keycap, or a
/// number introducing its own choice.
pub fn ask_match_choice(reply: &str, choices: &[String]) -> ChoiceMatch {
    let norm = ask_normalize_choice(reply);
    if norm.is_empty() {
        return ChoiceMatch::None;
    }
    let norm_choices: Vec<String> = choices.iter().map(|c| ask_normalize_choice(c)).collect();
    let mut hits: Vec<usize> = Vec::new();
    let mut hit = |n: usize| {
        if !hits.contains(&n) {
            hits.push(n);
        }
    };
    for (i, c) in norm_choices.iter().enumerate() {
        if !c.is_empty() && *c == norm {
            hit(i + 1);
        }
    }
    for (i, (_, glyph)) in ASK_KEYCAPS.iter().enumerate() {
        if i < choices.len() && js::trim(reply) == *glyph {
            hit(i + 1);
        }
    }
    let mut n = 0usize;
    let mut rest = String::new();
    let digits = norm.bytes().take_while(u8::is_ascii_digit).count();
    if (1..=2).contains(&digits) && digits == norm.len() {
        n = norm.parse().unwrap_or(0);
    } else {
        let u = jsre::utf16(&norm);
        if let Some(m) = re(r"^(\d{1,2})(?:\s*[.):：、。\-\]]\s*|\s+)(.*)$", "").exec(&u, 0) {
            n = m.text(&u, 1).unwrap_or_default().parse().unwrap_or(0);
            rest = ask_normalize_choice(&m.text(&u, 2).unwrap_or_default());
            if rest.is_empty() {
                return ChoiceMatch::None;
            }
            if rest.bytes().all(|b| b.is_ascii_digit()) {
                return ChoiceMatch::None;
            }
        }
    }
    if n >= 1 && n <= choices.len() && (rest.is_empty() || rest == norm_choices[n - 1]) {
        hit(n);
    }
    hits.sort_unstable();
    match hits.len() {
        0 => ChoiceMatch::None,
        1 => ChoiceMatch::Chosen(hits[0]),
        _ => ChoiceMatch::Ambiguous(hits),
    }
}

/// ASK_POLL and askNextPollDelay: the next poll delay, `elapsed_ms` into
/// the wait.
pub const ASK_POLL_MIN_MS: f64 = 1000.0;
pub fn ask_next_poll_delay(prev_ms: f64, elapsed_ms: f64) -> f64 {
    let cap = if elapsed_ms < 120_000.0 { 5000.0 } else { 20_000.0 };
    (prev_ms.max(ASK_POLL_MIN_MS) * 1.618033988749895).min(cap)
}
