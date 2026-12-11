// The pronoun warning on ask/poll: a question a bot posts on someone's behalf
// is read by people who cannot tell who 「你」「我」 / "you" / "I" refer to —
// the poster, the bot, or the reader. Name people (alice, 田中さん, deploybot)
// instead. Warning only — never blocks.
//
// Company terms (弊社/当社/御社) are fine and not flagged.

/** Text with what cannot be prose removed: code, URLs, Slack <…> tokens and
 *  bare @mentions — a pronoun inside a link or a handle is not a pronoun. */
function prose(text: string): string {
  return text
    .replace(/```[\s\S]*?```/g, " ")
    .replace(/`[^`\n]*`/g, " ")
    .replace(/<[^>\s]*>/g, " ")
    .replace(/https?:\/\/\S+/g, " ")
    .replace(/@[\p{L}\p{N}._-]+/gu, " ");
}

// CJK: no word boundaries, so longest first; 其他 (= "other") is not 他.
// 君 only stands alone — after a name (田中君) it is an honorific suffix.
const CJK = /(?<!其)(?:他们|她们|我们|咱们|我々|彼女|あなた|你|您|我|他|她|私|僕|俺|彼)|(?<![\p{Script=Han}\p{Script=Hiragana}\p{Script=Katakana}])君/gu;
const EN = /(?<![A-Za-z0-9_'’-])(?:I|me|my|we|us|our|you|your|he|she|him|her|they|them)(?![A-Za-z0-9_-])/gi;

/** The distinct pronouns found in `text`, in order of appearance. */
export function pronounMatches(text: string): string[] {
  const p = prose(text);
  const hits: { i: number; w: string }[] = [];
  for (const re of [CJK, EN]) {
    for (const m of p.matchAll(re)) {
      // English "I" only as the capital pronoun, never a lowercase "i".
      if (re === EN && m[0].toLowerCase() === "i" && m[0] !== "I") continue;
      hits.push({ i: m.index!, w: m[0] });
    }
  }
  hits.sort((a, b) => a.i - b.i);
  return [...new Set(hits.map((h) => h.w))];
}

/** The stderr warning for `slack ask|poll`, or undefined when clean. */
export function pronounWarning(cmd: "ask" | "poll", texts: string[]): string | undefined {
  const words = [...new Set(texts.flatMap(pronounMatches))];
  if (!words.length) return undefined;
  return `⚠ slack ${cmd}: personal pronoun(s) ${words.map((w) => `「${w}」`).join(" ")} — readers can't tell who that is when a bot posts on someone's behalf; name people instead (e.g. alice, 田中さん, deploybot)`;
}
