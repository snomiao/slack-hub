import { describe, expect, test } from "./harness.ts";
import { pronounMatches, pronounWarning } from "../ts/pronounHint.ts";

describe("pronoun warning: positives", () => {
  for (const [t, w] of [
    ["你要不要合并这个 PR？", "你"],
    ["我们今天发送吗", "我们"],
    ["他们同意了吗", "他们"],
    ["咱们先停一下？", "咱们"],
    ["您确认一下", "您"],
    ["私が出してよいですか？", "私"],
    ["彼女に聞いてもいい？", "彼女"],
    ["あなたの判断で", "あなた"],
    ["君はどう思う？", "君"],
    ["Should I merge it?", "I"],
    ["Can you check the build?", "you"],
    ["Do they agree?", "they"],
    ["I'm ready — ship?", "I"],
  ] as const) test(t, () => expect(pronounMatches(t)).toContain(w));
  test("warning names every word once", () => {
    const w = pronounWarning("ask", ["你和我？", "我"]);
    expect(w).toContain("「你」");
    expect(w).toContain("「我」");
    expect(w!.match(/「我」/g)!.length).toBe(1);
  });
});

describe("pronoun warning: negatives", () => {
  for (const t of [
    "alice: merge PR #12?",
    "弊社のフォームで送りますか？",
    "当社と御社の契約",
    "田中さんは確認済みですか？",
    "田中君は確認済み？",
    "其他公司也发送吗？",
    "see https://example.com/you/me?we=1",
    "<https://example.com/our|the doc> is updated",
    "run `echo I am you` first?",
    "ping @them and <@U123>",
    "the issue is fixed in your-repo-less form: none",
    "iOS build ok?",
  ]) test(t, () => expect(pronounMatches(t)).toEqual([]));
  test("no warning when clean", () => expect(pronounWarning("poll", ["alice or deploybot?", "A", "B"])).toBeUndefined());
});
