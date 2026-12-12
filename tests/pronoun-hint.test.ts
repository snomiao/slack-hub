// The pronoun check on the ask/poll gate (ts/pronounHint.ts). The CLI side —
// the warning in the preview, the --code run unchanged — is in ask.test.ts;
// rs/src/ask/pronoun.rs runs the same patterns and has the same cases.
import { describe, expect, test } from "./harness.ts";
import { PRONOUN_MAX_LINES, PRONOUN_SECTION, pronounLines, pronounMatches } from "../ts/pronounHint.ts";

const words = (t: string) => pronounMatches(t).map((m) => m.word);

describe("pronoun check: matches in each language", () => {
  for (const [lang, cases] of [
    ["zh", [["这次由我来上线吗？", "我"], ["我们今天发吗", "我们"], ["你来上", "你"], ["你们先停", "你们"], ["您确认一下", "您"], ["咱们先停一下", "咱们"]]],
    ["ja", [["私が出します", "私"], ["僕がやります", "僕"], ["俺がやる", "俺"], ["あなたの判断で", "あなた"], ["君はどう思う？", "君"], ["我々で対応します", "我々"]]],
    ["en", [["Should I merge it?", "I"], ["ping me", "me"], ["my PR", "my"], ["we ship", "we"], ["tell us", "us"], ["our build", "our"], ["can you check", "you"], ["your call", "your"], ["I'm ready", "I"], ["you're up", "you"]]],
  ] as const) {
    for (const [t, w] of cases) test(`${lang}: ${t}`, () => expect(words(t)).toEqual([w]));
  }
  test("a pronoun next to a compound is still one (来自我们, 我慢慢来, 私達, それで君は)", () => {
    expect(words("来自我们公司")).toEqual(["我们"]);
    expect(words("我慢慢来")).toEqual(["我"]);
    expect(words("私達で対応")).toEqual(["私"]);
    expect(words("それで君はどう？")).toEqual(["君"]);
  });
  test("an @tag is skipped, the words around it are not", () => {
    expect(words("ping @me, I mean you")).toEqual(["I", "you"]);
    expect(words("请@bob 看，我来")).toEqual(["我"]);
  });
  test("several, in order of appearance", () => {
    expect(words("你和我？ or you and me")).toEqual(["你", "我", "you", "me"]);
  });
});

describe("pronoun check: no match", () => {
  for (const t of [
    "自我介绍一下",
    "我慢してください",
    "iOS build ok?",
    "IPv4 only",
    "US region", // all caps: an acronym
    "I/O bound",
    "us-east-1",
    "my.cnf",
    "readme",
    "yours", // not on the list
    "私立大学", "隐私政策", "私信一下", "公僕", "君主", "山田君はOK？", "迷你版",
    "弊社のフォームで送りますか？",
    "see https://example.com/you/me?we=1",
    "<https://example.com/our|the doc> is updated",
    "run `echo I am you` first?",
    "ping @me and <@U00000001>",
    ":us: flag",
    // Japanese business text: 怪我 is an injury, Myページ and タイプI are
    // Japanese compounds, and an email address is not a pronoun.
    "怪我はありませんでした", "怪我人なし",
    "Myページからログインしてください", "タイプIの件", "Iターン採用",
    "mail me@example.com", "you@example.com or us@example.com",
  ]) test(t, () => expect(words(t)).toEqual([]));
});

describe("pronoun check: context", () => {
  test("the word in brackets, cut with … on a side that goes on", () => {
    expect(pronounMatches("Should I ship it, or do you want to?").map((m) => [m.index, m.context])).toEqual([
      [7, "Should [I] ship it, …"],
      [24, "…it, or do [you] want to?"],
    ]);
  });
  test("whitespace runs become one space; a surrogate pair at the cut stays whole", () => {
    expect(pronounMatches("𠀋𠀋𠀋𠀋𠀋𠀋\n我来")[0]!.context).toBe("…𠀋𠀋𠀋𠀋𠀋 [我]来");
  });
});

describe("pronoun check: the gate's section", () => {
  test("nothing for a card that names people", () => {
    expect(pronounLines("en", "<@U00000001> alice or deploybot?", "", ["alice", "deploybot"])).toEqual([]);
  });
  test("en: field, word and context for each match, choices numbered from 1", () => {
    const l = pronounLines("en", "Should I ship it?", "", ["alice", "you take it"]);
    expect(l[0]).toBe(PRONOUN_SECTION);
    expect(l[1]).toContain("write who acts by name");
    expect(l.slice(2)).toEqual([`    question: "I" — Should [I] ship it?`, `    choice 2: "you" — [you] take it`]);
  });
  test("ja copy from the ja pack", () => {
    const l = pronounLines("ja", "这次由我来上线吗？", "背景: 你看一下", ["我来上"]);
    expect(l[1]).toContain("名前");
    expect(l.slice(2)).toEqual([
      "    質問: 「我」 — 这次由[我]来上线吗？",
      "    本文: 「你」 — 背景: [你]看一下",
      "    選択肢 1: 「我」 — [我]来上",
    ]);
  });
  test(`at most ${PRONOUN_MAX_LINES} matches listed, the rest counted`, () => {
    const l = pronounLines("en", Array.from({ length: PRONOUN_MAX_LINES + 3 }, () => "you").join(" "), "", []);
    expect(l.length).toBe(2 + PRONOUN_MAX_LINES + 1);
    expect(l.at(-1)).toBe("    … and 3 more");
  });
});
