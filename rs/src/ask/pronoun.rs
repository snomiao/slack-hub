//! ts/pronounHint.ts: the pronoun check on the ask/poll gate. A card is read
//! out of context, by more than one person, and its answer is kept on
//! record, so a pronoun names nobody; the gate lists each one (field, word,
//! context) and asks for a name. Warning only, preview only.
//!
//! The pattern strings are the TypeScript's, character for character, run
//! through jsre: every index, and so every context, is the one JavaScript
//! gives. The known limits are listed in ts/pronounHint.ts.

use super::model::AskCopy;
use crate::config::HandBack;
use crate::jsre::{self, Re};

/// PRONOUN_MASKS: what cannot be prose, blanked to spaces of the same
/// UTF-16 length, in this order. An @ inside a word (an email address) is
/// not a tag: it is left to EN.
const MASKS: [(&str, &str); 6] = [
    (r"```[\s\S]*?```", "g"),
    (r"`[^`\n]*`", "g"),
    (r"<(?:[@#!]|https?:|mailto:)[^>\n]*>", "g"),
    (r"https?:\/\/\S+", "g"),
    (r":[a-z0-9_+-]+:", "g"),
    (r"(?<![A-Za-z0-9._@<\-])@[\p{L}\p{N}._-]+", "gu"),
];

/// PRONOUN_CJK.
const CJK: &str = concat!(
    r"我们|你们|咱们|我々|あなた|俺|(?<!迷)你|您",
    r"|(?<![忘无無唯怪])(?:(?<=[来來出源发發各独獨]自)|(?<!自))我(?!慢(?!\p{Script=Han}))",
    r"|(?<![公自隐隱无無走徇营營偏家])私(?:(?=[達达共宛]|自身|個人)|(?!\p{Script=Han}))",
    r"|(?<![公奴下家老臣童僮義义忠])僕(?:(?=[達达等]|自身)|(?!\p{Script=Han}))",
    r"|(?<![\p{Script=Han}\p{Script=Katakana}\p{Script=Latin}\p{N}ー])君(?:(?=[達达等]|自身)|(?!\p{Script=Han}))",
);

/// PRONOUN_EN.
const EN: &str = concat!(
    r"(?<![\p{Script=Latin}\p{N}\p{Script=Katakana}ー_\-/.@#\\~+=&%$])",
    r"(?:I|[Mm][EeYy]|[Ww][Ee]|[Uu][Ss]|[Oo][Uu][Rr]|[Yy][Oo][Uu][Rr]?)",
    r"(?![\p{Script=Latin}\p{N}\p{Script=Katakana}ー_])(?![\-/.@\\][\p{Script=Latin}\p{N}])",
);

/// CONTEXT: code units kept on each side of a match.
const CONTEXT: usize = 10;
/// PRONOUN_MAX_LINES.
const MAX_LINES: usize = 10;
/// PRONOUN_SECTION.
const SECTION: &str = "--- Pronouns ---------------------------------";

/// One PronounMatch.
#[derive(Debug, PartialEq)]
pub struct Match {
    pub word: String,
    /// UTF-16 index in the field's text.
    pub index: usize,
    pub context: String,
}

fn re(src: &str, flags: &str) -> Re {
    Re::new(src, flags).expect("the TypeScript's own pattern")
}

fn mask(text: &str) -> String {
    let mut t = text.to_string();
    for (src, flags) in MASKS {
        t = re(src, flags).replace_all(&t, |m, _| " ".repeat(m.end - m.start));
    }
    t
}

fn context(u: &[u16], start: usize, end: usize) -> String {
    let mut a = start.saturating_sub(CONTEXT);
    let mut b = (end + CONTEXT).min(u.len());
    // Never cut a surrogate pair in half.
    if a > 0 && (0xDC00..=0xDFFF).contains(&u[a]) {
        a -= 1;
    }
    if b < u.len() && (0xD800..=0xDBFF).contains(&u[b - 1]) {
        b += 1;
    }
    let s = format!(
        "{}{}[{}]{}{}",
        if a > 0 { "…" } else { "" },
        String::from_utf16_lossy(&u[a..start]),
        String::from_utf16_lossy(&u[start..end]),
        String::from_utf16_lossy(&u[end..b]),
        if b < u.len() { "…" } else { "" },
    );
    re(r"\s+", "g").replace_all_str(&s, " ")
}

/// pronounMatches: every personal pronoun in `text`, in order.
pub fn matches(text: &str) -> Vec<Match> {
    let masked = jsre::utf16(&mask(text));
    let mut hits: Vec<Match> = Vec::new();
    for src in [CJK, EN] {
        for m in re(src, "gu").all(&masked) {
            let w = m.text(&masked, 0).unwrap_or_default();
            // US, ME: an acronym, not a person.
            if w.encode_utf16().count() > 1 && w.chars().all(|c| c.is_ascii_uppercase()) {
                continue;
            }
            hits.push(Match { word: w, index: m.start, context: context(&masked, m.start, m.end) });
        }
    }
    hits.sort_by_key(|h| h.index);
    hits
}

/// pronounLines: the gate's pronoun section, empty when the card names
/// people throughout; its words from `copy`, the card language's pack.
pub fn lines(copy: &AskCopy, question: &str, body: &str, choices: &[String]) -> Result<Vec<String>, HandBack> {
    let mut fields: Vec<(String, &str)> = vec![(copy.pronoun_question().to_string(), question), (copy.pronoun_body().to_string(), body)];
    for (i, c) in choices.iter().enumerate() {
        fields.push((copy.pronoun_choice(i + 1)?, c));
    }
    let all: Vec<(&str, Match)> = fields.iter().flat_map(|(label, text)| matches(text).into_iter().map(move |m| (label.as_str(), m))).collect();
    if all.is_empty() {
        return Ok(Vec::new());
    }
    let mut out = vec![SECTION.to_string(), format!("  {}", copy.pronoun_header)];
    for (label, m) in all.iter().take(MAX_LINES) {
        out.push(format!("    {}", copy.pronoun_match(label, &m.word, &m.context)?));
    }
    if all.len() > MAX_LINES {
        out.push(format!("    {}", copy.pronoun_more(all.len() - MAX_LINES)?));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(t: &str) -> Vec<String> {
        matches(t).into_iter().map(|m| m.word).collect()
    }

    #[test]
    fn each_language() {
        for (t, w) in [
            ("这次由我来上线吗？", "我"),
            ("我们今天发吗", "我们"),
            ("你来上", "你"),
            ("你们先停", "你们"),
            ("您确认一下", "您"),
            ("咱们先停一下", "咱们"),
            ("私が出します", "私"),
            ("僕がやります", "僕"),
            ("俺がやる", "俺"),
            ("あなたの判断で", "あなた"),
            ("君はどう思う？", "君"),
            ("我々で対応します", "我々"),
            ("Should I merge it?", "I"),
            ("ping me", "me"),
            ("my PR", "my"),
            ("we ship", "we"),
            ("tell us", "us"),
            ("our build", "our"),
            ("can you check", "you"),
            ("your call", "your"),
            ("I'm ready", "I"),
            ("来自我们公司", "我们"),
            ("我慢慢来", "我"),
            ("私達で", "私"),
            ("それで君は", "君"),
        ] {
            assert_eq!(words(t), vec![w.to_string()], "{t}");
        }
    }

    #[test]
    fn not_pronouns() {
        for t in [
            "自我介绍", "我慢してください", "iOS build ok?", "IPv4 only", "US region", "I/O bound", "us-east-1", "my.cnf", "私立大学", "隐私政策", "私信一下", "公僕",
            "君主", "山田君はOK？", "迷你版", "see https://example.com/you/me", "run `echo I am you`", "<@U00000001> ok", ":us: flag", "@me ping", "yours", "myself",
            "怪我はありません", "怪我人なし", "mail me@example.com", "you@example.com", "Myページから", "タイプIの件", "Iターン",
        ] {
            assert_eq!(words(t), Vec::<String>::new(), "{t}");
        }
    }

    #[test]
    fn context_is_cut_and_bracketed() {
        let m = matches("Should I ship it, or do you want to?");
        assert_eq!(m.iter().map(|m| (m.index, m.context.as_str())).collect::<Vec<_>>(), vec![(7, "Should [I] ship it, …"), (24, "…it, or do [you] want to?")]);
        // A surrogate pair at the cut is kept whole; newlines become a space.
        let m = matches("𠀋𠀋𠀋𠀋𠀋𠀋\n我来");
        assert_eq!(m[0].context, "…𠀋𠀋𠀋𠀋𠀋 [我]来");
    }
}
