// The pronoun check on the ask, ask --edit and poll gates.
//
// A card is read out of context, by more than one person, and its answer is
// kept on record. A choice that says 「我来上」 or "I'll take it" names nobody
// once the card is forwarded, quoted, or read a week later: which "I"? So the
// gate lists every personal pronoun in the question, the body and the choices
// (field, word, a little context) and asks for a name instead: a person or a
// lane. Warning only: nothing is refused, and the --code flow is untouched
// (the code hashes what is posted, not this preview).
//
// The words are first and second person only, the ones that hide who acts and
// who is asked:
//   zh 我 我们 你 你们 您 咱们 · ja 私 僕 俺 あなた 君 我々 · en I me my we us our you your
//
// Known limits (README and SKILL.md say the same). A heuristic, not a parser:
// - CJK has no word boundaries. A short list of compounds is skipped (自我,
//   我慢, 忘我, 无我, 唯我, 怪我, 迷你; 私/僕/君 followed by another kanji, as
//   in 私立 私信 隐私 公僕 君主; 君 after a name, as in 山田君), so a rarer
//   compound can still warn (我儘, 我慢強い), a pronoun written straight
//   before a kanji (私見) can be missed, and so can Chinese 怪我 ("blame me");
//   私達, 私自身, 僕等 and 君達 are kept.
// - English: whole words only; `I` only as a capital; all-caps words (US, ME)
//   are taken for acronyms; joined tokens (I/O, us-east-1, my.cnf, an email
//   address, a word run into katakana as in Myページ) are not words. A roman
//   numeral (Phase I) or an initial (Iさん) still warns.
// - Not checked: third person, kana spellings (わたし, ぼく, きみ),
//   possessives and reflexives (yours, myself), company words (弊社, 当社).
// - Code spans, URLs, Slack <…> tokens, :emoji: and @names are skipped.
//
// One source for two implementations: rs/src/ask/pronoun.rs runs these same
// pattern strings through jsre (ECMAScript semantics, UTF-16 indices), and
// tests/parity/ask-poll.test.ts holds the two gates to the same output.
import { ASK_COPY, type AskLang } from "./ask.ts";

/** What cannot be prose, blanked to spaces of the same length (so every index
 *  still points into the original): code, Slack's <…> tokens, URLs, :emoji:,
 *  @names. Applied in this order. An @ inside a word is an email address, not
 *  a tag (the same lookbehind as the mention encoder in ts/format.ts): it is
 *  left for PRONOUN_EN, which does not take `me` in me@example.com. */
export const PRONOUN_MASKS: readonly (readonly [string, string])[] = [
  ["```[\\s\\S]*?```", "g"],
  ["`[^`\\n]*`", "g"],
  ["<(?:[@#!]|https?:|mailto:)[^>\\n]*>", "g"],
  ["https?:\\/\\/\\S+", "g"],
  [":[a-z0-9_+-]+:", "g"],
  ["(?<![A-Za-z0-9._@<\\-])@[\\p{L}\\p{N}._-]+", "gu"],
];

/** zh and ja. Longest first; each single character carries its own guard
 *  against the compounds it hides in (see the limits above). */
export const PRONOUN_CJK =
  "我们|你们|咱们|我々|あなた|俺|(?<!迷)你|您" +
  "|(?<![忘无無唯怪])(?:(?<=[来來出源发發各独獨]自)|(?<!自))我(?!慢(?!\\p{Script=Han}))" +
  "|(?<![公自隐隱无無走徇营營偏家])私(?:(?=[達达共宛]|自身|個人)|(?!\\p{Script=Han}))" +
  "|(?<![公奴下家老臣童僮義义忠])僕(?:(?=[達达等]|自身)|(?!\\p{Script=Han}))" +
  "|(?<![\\p{Script=Han}\\p{Script=Katakana}\\p{Script=Latin}\\p{N}ー])君(?:(?=[達达等]|自身)|(?!\\p{Script=Han}))";

/** en: whole words. Not after a letter, digit, katakana or a joining
 *  character (paths, options, handles), not before a letter, digit or katakana
 *  (Myページ, タイプI: a Japanese compound, not English), and not before a
 *  joining character that continues the token (I/O, us-east-1, my.cnf,
 *  me@example.com). */
export const PRONOUN_EN =
  "(?<![\\p{Script=Latin}\\p{N}\\p{Script=Katakana}ー_\\-/.@#\\\\~+=&%$])" +
  "(?:I|[Mm][EeYy]|[Ww][Ee]|[Uu][Ss]|[Oo][Uu][Rr]|[Yy][Oo][Uu][Rr]?)" +
  "(?![\\p{Script=Latin}\\p{N}\\p{Script=Katakana}ー_])(?![\\-/.@\\\\][\\p{Script=Latin}\\p{N}])";

/** Code units of context kept on each side of a match. */
const CONTEXT = 10;
/** Matches listed before the rest are summed up as "… and N more". */
export const PRONOUN_MAX_LINES = 10;
export const PRONOUN_SECTION = "--- Pronouns ---------------------------------";

export type PronounMatch = {
  /** As written: `我`, `you`, `I`. */
  word: string;
  /** UTF-16 index in the field's text. */
  index: number;
  /** The word in brackets with up to CONTEXT code units either side, taken
   *  from the masked text (so no `<@U…>` halves), whitespace runs as one
   *  space, `…` where it was cut. */
  context: string;
};

function mask(text: string): string {
  let t = text;
  for (const [src, flags] of PRONOUN_MASKS) t = t.replace(new RegExp(src, flags), (m) => " ".repeat(m.length));
  return t;
}

const isHigh = (u: number) => u >= 0xd800 && u <= 0xdbff;
const isLow = (u: number) => u >= 0xdc00 && u <= 0xdfff;

function context(text: string, start: number, end: number): string {
  let a = Math.max(0, start - CONTEXT);
  let b = Math.min(text.length, end + CONTEXT);
  // Never cut a surrogate pair in half.
  if (a > 0 && isLow(text.charCodeAt(a))) a--;
  if (b < text.length && isHigh(text.charCodeAt(b - 1))) b++;
  const s = `${a > 0 ? "…" : ""}${text.slice(a, start)}[${text.slice(start, end)}]${text.slice(end, b)}${b < text.length ? "…" : ""}`;
  return s.replace(/\s+/g, " ");
}

/** Every personal pronoun in `text`, in order of appearance. */
export function pronounMatches(text: string): PronounMatch[] {
  const p = mask(text);
  const hits: PronounMatch[] = [];
  for (const src of [PRONOUN_CJK, PRONOUN_EN]) {
    for (const m of p.matchAll(new RegExp(src, "gu"))) {
      const w = m[0];
      if (w.length > 1 && /^[A-Z]+$/.test(w)) continue; // US, ME: an acronym, not a person
      hits.push({ word: w, index: m.index!, context: context(p, m.index!, m.index! + w.length) });
    }
  }
  return hits.sort((x, y) => x.index - y.index);
}

/** The gate's pronoun section for a card: empty when it names people
 *  throughout. Its words come from the language pack of `lang`. */
export function pronounLines(lang: AskLang, question: string, body: string, choices: string[]): string[] {
  const c = ASK_COPY[lang];
  const fields: { label: string; text: string }[] = [
    { label: c.pronounField("question"), text: question },
    { label: c.pronounField("body"), text: body },
    ...choices.map((text, i) => ({ label: c.pronounField("choice", i + 1), text })),
  ];
  const all = fields.flatMap((f) => pronounMatches(f.text).map((m) => ({ label: f.label, m })));
  if (!all.length) return [];
  const shown = all.slice(0, PRONOUN_MAX_LINES);
  return [
    PRONOUN_SECTION,
    `  ${c.pronounHeader}`,
    ...shown.map(({ label, m }) => `    ${c.pronounMatch(label, m.word, m.context)}`),
    ...(all.length > shown.length ? [`    ${c.pronounMore(all.length - shown.length)}`] : []),
  ];
}
