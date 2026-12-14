// The ask/poll message model and ts/tick.ts, run by bun over a corpus: what
// rs/src/ask/{model,poll_model,tick}.rs must give for each input. The records
// are in ask-model.json, which `cargo test` compares the Rust against;
// tests/parity/ask-poll.test.ts checks that bun still gives them
// (PARITY_ASK_MODEL=1 rewrites the file).
//
// The packs are the package's (locales/): the corpus is built in an empty
// directory, so no .slack-hub/locales override applies.
import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import {
  ASK_KEYCAPS, applyInvalidNotice, askBuildResolvedText, askBuildText, askBuildVoidText, askDetectLang, askExplainReject,
  askFlatten, askIsExplainNote, askLangOfLocale, askMatchChoice, askNextPollDelay, askParseMessage, askReplyPicked,
  askResolveLang, askResolvedHow, askResolvedKeep, askSalvageUnreadable, askSeedMarker, readInvalidNotice, ASK_COPY,
  type AskLang,
} from "../../ts/ask.ts";
import { pollBuildClosedText, pollBuildText, pollParseMessage, pollTally } from "../../ts/poll.ts";
import { keepLanePrefix, tickText } from "../../ts/tick.ts";
import { pronounMatches } from "../../ts/pronounHint.ts";
import { ROOT } from "./runner.ts";

/** pollFormatTallies from ts/cli.ts's source (cli.ts runs main() when imported). */
function cliSource(name: string): string {
  const src = readFileSync(join(ROOT, "ts", "cli.ts"), "utf8");
  const at = src.search(new RegExp(`^function ${name}\\(`, "m"));
  const open = src.indexOf("{", src.indexOf(")", at));
  let depth = 0;
  for (let i = open; i < src.length; i++) {
    if (src[i] === "{") depth++;
    else if (src[i] === "}" && --depth === 0) return src.slice(at, i + 1);
  }
  throw new Error(`ts/cli.ts: ${name} does not end`);
}
const transpiler = new Bun.Transpiler({ loader: "ts" });
const pollFormatTallies = new Function("POLL_KEYCAPS", `${transpiler.transformSync(cliSource("pollFormatTallies"))}\nreturn pollFormatTallies;`)(ASK_KEYCAPS) as
  (t: { choice: string; count: number }[]) => string[];

export type Record_ = { fn: string; input: unknown; output: unknown };

const QUESTIONS = ["Ship it?", "<@U00000001> どうしますか？", "multi\nline *bold* q", "*重要* 件", "a &lt;b&gt; &amp; c", "q*"];
const BODIES = ["", "context line", "body\n\nwith a blank", "1️⃣ これは本文です", "> quoted\n> more", "ℹ️ a last line"];
const CHOICE_SETS: string[][] = [
  [], ["yes", "no"], ["a\nb", "  c  ", "d"], Array.from({ length: 12 }, (_, i) => `opt ${i + 1}`), ["2", "1", "0"], ["中止", "続行"],
];

/** Texts a question can be read back as: built, then bent in the ways real messages are. */
function variants(t: string, lang: AskLang): string[] {
  const lines = t.split("\n");
  const out = [t];
  out.push(applyInvalidNotice(t, ["U00000002", "W00000003"], lang));
  out.push(t.replace(/:one:/g, "1️⃣").replace(/:two:/g, "2️⃣"));
  out.push(t.replace(/:heavy_plus_sign: /, ":question: "));
  out.push(t.replace(/:heavy_plus_sign: [^\n]*\n/, ""));
  out.push(t.replace(/:information_source: /, "ℹ️ "));
  out.push(t.replace(/\n/g, " "));
  if (lines.length > 3) out.push([...lines.slice(0, 2), ...lines.slice(3)].join("\n"));
  if (lines.length > 4) out.push([...lines.slice(0, lines.length - 3), ...lines.slice(lines.length - 2)].join("\n"));
  out.push(t.replace(/^:question: /, ""));
  return out;
}

const HAND_MADE = [
  "", "   ", "hello", "_x_", "*q*\n\n_Reply to this message — your reply is the answer._", ":question: *q*",
  ":no_entry_sign: *q*\n_Void: stale — this question no longer takes answers._\n↪ Replaced by: https://acme.slack.com/archives/C00000001/p1700000000000100\n\nbody",
  ":no_entry_sign: *q*\n_無効 — この質問への回答は受け付けません。_\n↪ 新しい質問： x\n\nbody", ":no_entry_sign: *q*\n_\nmore",
  ":no_entry_sign: *two\nlines*\n_stamp_\n↪ x:no space", ":no_entry_sign: 🚫 deploy frozen", "🚫 deploy frozen\n_x_",
  "【superseded / 作废】:question: *old &amp; q*\n\nrest", "【VOID】 nothing here", "【無効】:question: *x*",
  ":white_check_mark: *q*\n_Answered by reply (2)_\n\n> 2. b\n> more\n\nbody\n> not the answer",
  ":white_check_mark: *q*\n_リアクション 1️⃣で回答済み (alice)_\n\n&gt; yes &amp;lt;\n\n:one: yes", ":white_check_mark: *q*\n_x_\n\nno quote",
  ":white_check_mark: *q*\n> old style\n> answer", ":white_check_mark: Deployed\n> v1.2", ":white_check_mark: *q*\nnot stamped\n> a",
  ":white_check_mark: *a\nb*\n_返信で回答済み_\n\n> x", ":white_check_mark: *q*\n_返信 (12)で回答済み_\n\n> 12",
  ":question: *q*\n\n:one: a\n:two: b\n\n_Press one of the reactions below to answer. If none fits, reply to this message._",
  ":question: *q*\n:one: a\n\n_Press one of the reactions below to answer. If none fits, reply to this message._",
  ":question: *q*\n\n:two: a\n\n_Press one of the reactions below to answer. If none fits, reply to this message._",
  ":question: *q*\n\n:one:\n:two: b\n\n_Press one of the reactions below to answer. If none fits, reply to this message._",
  ":question: *q*\n\n(11) x\n_Choices 11 and up have no reaction — answer them with a reply._\n\n_Press one of the reactions below to answer. If none fits, reply to this message._",
  ":question: *\n*\n\n_Reply to this message — your reply is the answer._", ":question: *\n\n_Reply to this message — your reply is the answer._",
  ":question: *q*\n\nℹ️ body line\n\n_Reply to this message — your reply is the answer._",
  "*q*\n\n:information_source: Explain — press to ask the asker for more detail (not an answer)\n\n_Reply to this message — your reply is the answer._",
  ":question: *q* rest of a flattened body _Reply in this message's *thread* — your reply is the answer (ordinary channel posts are not picked up as answers)._",
  ":question: *q* :one: a :heavy_plus_sign: Other — reply in the thread _:warning: Several choices are selected, so this is not counted as an answer — keep only one: <@U1>_    _Press one of the reactions below to answer. If none fits, reply in this message's *thread* (ordinary channel posts are not picked up as answers)._",
  ":question: *q*\tx _このメッセージに返信してください。本文がそのまま回答になります。_", ":question: *q*x", ":question: **",
];

const REPLIES = [
  "1", "１", "1.", "1)", "1 -", "1-2", "2. 中止", "「中止」。", "中止", "ｙｅｓ", "YES!", "1️⃣", "2️⃣", " 2️⃣ ", "10", "100", "(release)", "1. (Release)",
  "yes no", "  ", "", "*yes*", "1 yes", "2 yes", "Yes.", "no?", "11", "11. opt 11", "12 opt 12", "⑦", "Ⅻ", "０", "0", "1 . yes", "1：yes", "1、 no",
  "`no`", "~~yes~~", "『続行』", "（中止）", "[hold]", "1] yes", "opt 3", "OPT  3", "opt 3", "3\nopt 3", "﻿yes﻿",
];
/** The gate's pronoun check: each language, the compounds and tokens it
 *  must leave alone, the masks, and the context cut around surrogate pairs. */
const PRONOUN_INPUTS = [
  "这次由我来上线吗？", "我们", "你们看", "咱们", "您好", "迷你版", "自我介绍", "来自我们", "来自我的", "我慢して", "我慢慢来",
  "私が", "私立", "隐私。", "私達", "私自身", "公僕", "僕ら", "俺", "あなた方", "君は", "それで君が", "山田君", "タロウ君", "Taro君", "君主", "君達", "我々",
  "Should I?", "I'm", "iOS", "IPv4", "I/O", "US", "Us too", "us-east-1", "my.cnf", "me@x.example", "yours", "your call", "'you'",
  "you@x.example", "请@bob 看，我来", "怪我人", "Myページ", "タイプI", "`you`", "```\nyou\n```", "<@U00000001|you>", "<https://x.example/our|our doc>", "https://x.example/you", ":us:", "@me", "Phase I.",
  "𠀋𠀋𠀋𠀋𠀋𠀋\n我来", "a\u001b[31myou", "line one\n\n  you\tthere", "you you you you you you you you you you you you",
];
const MATCH_CHOICES: string[][] = [["yes", "no"], ["中止", "続行"], ["(Release)", "Hold"], CHOICE_SETS[3]!, ["0", "1", "2"], ["yes", "yes"], ["", "x"]];

export function bunGives(): Record_[] {
  const out: Record_[] = [];
  const rec = (fn: string, input: unknown, f: () => unknown) => {
    let output: unknown;
    try {
      output = f();
    } catch (e) {
      output = { thrown: e instanceof Error ? e.message : String(e) };
    }
    out.push({ fn, input, output: output === undefined ? null : output });
  };
  const cwd = process.cwd();
  const dir = mkdtempSync(join(tmpdir(), "ask-model-"));
  process.chdir(dir);
  try {
    rec("copy", null, () => ({ ja: copyOf("ja"), en: copyOf("en") }));
    // askNormalizeChoice's NFKC: every code point it changes, as one digest.
    rec("nfkc", null, () => {
      const h = new Bun.CryptoHasher("sha256");
      let count = 0;
      for (let cp = 0; cp <= 0x10ffff; cp++) {
        if (cp >= 0xd800 && cp <= 0xdfff) continue;
        const c = String.fromCodePoint(cp);
        const n = c.normalize("NFKC");
        if (n !== c) { h.update(`${cp}:${n}\n`); count++; }
      }
      return { count, sha256: h.digest("hex") };
    });
    const texts: string[] = [...HAND_MADE];
    let k = 0;
    for (const choices of CHOICE_SETS) {
      for (const threadOnly of [true, false]) {
        for (const lang of ["ja", "en"] as AskLang[]) {
          for (const explain of [false, true]) {
            const question = QUESTIONS[k % QUESTIONS.length]!;
            const body = BODIES[k % BODIES.length]!;
            k++;
            const input = { question, body, reactable: choices.slice(0, 10), overflow: choices.slice(10), threadOnly, lang, explain };
            rec("askBuildText", input, () => askBuildText(question, body, input.reactable, input.overflow, threadOnly, lang, explain));
            const t = askBuildText(question, body, input.reactable, input.overflow, threadOnly, lang, explain);
            texts.push(...(k % 4 === 1 ? variants(t, lang) : [t, t.replace(/\n/g, " ")]));
            for (const choice of [undefined, 1, 2, 11, 12, 13]) if (k % 3 === 0 || (k % 3 === 1 && choice === 1)) rec("askResolvedKeep", { text: t, choice: choice ?? null }, () => askResolvedKeep(t, choice));
            const found = { answer: choices[0] ?? "free\ntext", how: "reaction 1️⃣", who: "U1", choice: 1 };
            for (const keep of [undefined, askResolvedKeep(t, 1)]) {
              if (k % 2) rec("askBuildResolvedText", { question, found, who: k % 2 ? "alice" : "", lang, keep: keep ?? null }, () => askBuildResolvedText(question, found, k % 2 ? "alice" : "", lang, keep));
              if (k % 4 === 0) texts.push(askBuildResolvedText(question, found, "alice", lang, keep));
            }
            for (const [reason, sup] of [["", undefined], [" stale\nnow ", "https://acme.slack.com/archives/C00000001/p1700000000000100"]] as const) {
              if (k % 2 === 0) rec("askBuildVoidText", { question, reason, lang, body, supersededBy: sup ?? null }, () => askBuildVoidText(question, reason, lang, body || undefined, sup));
              if (k % 4 === 1) texts.push(askBuildVoidText(question, reason, lang, body || undefined, sup));
            }
          }
        }
      }
    }
    // Multi-select questions (`--multi`): the instruction line carries it.
    for (const choices of CHOICE_SETS.filter((c) => c.length >= 2)) {
      for (const threadOnly of [true, false]) {
        for (const lang of ["ja", "en"] as AskLang[]) {
          for (const explain of [false, true]) {
            const question = QUESTIONS[k % QUESTIONS.length]!;
            const body = BODIES[k % BODIES.length]!;
            k++;
            const input = { question, body, reactable: choices.slice(0, 10), overflow: choices.slice(10), threadOnly, lang, explain, multi: true };
            rec("askBuildText", input, () => askBuildText(question, body, input.reactable, input.overflow, threadOnly, lang, explain, true));
            const t = askBuildText(question, body, input.reactable, input.overflow, threadOnly, lang, explain, true);
            texts.push(...(k % 4 === 1 ? variants(t, lang) : [t, t.replace(/\n/g, " ")]));
            const found = { answer: choices.slice(0, 2).join("\n"), how: ASK_COPY[lang].howReplyN("1, 2"), who: "U1", choices: [1, 2] };
            texts.push(askBuildResolvedText(question, found, "alice", lang));
          }
        }
      }
    }
    // One record per text: everything that reads a message, on it.
    for (const t of [...new Set(texts)]) {
      const apply = applyInvalidNotice(t, ["U00000005"], "en");
      const clear = applyInvalidNotice(t, []);
      rec("text", t, () => ({
        parse: askParseMessage(t), seed: askSeedMarker(t), reject: askExplainReject(t), how: askResolvedHow(t), salvage: askSalvageUnreadable(t),
        invalid: readInvalidNotice(t), clear: clear === t ? null : clear, apply: apply === t ? null : apply, note: askIsExplainNote(t), lang: askDetectLang(t),
        poll: pollParseMessage(t).kind,
      }));
    }
    for (const t of [ASK_COPY.ja.explainNote, `  ${ASK_COPY.en.explainNote}\n`, ASK_COPY.en.explainNote.replace(":information_source:", "ℹ️")]) rec("askIsExplainNote", t, () => askIsExplainNote(t));
    for (const choices of MATCH_CHOICES) {
      for (const reply of REPLIES) {
        rec("askMatchChoice", { reply, choices }, () => askMatchChoice(reply, choices));
        if (choices.length <= 3) for (const n of [1, 2]) rec("askReplyPicked", { reply, answer: choices[n - 1] ?? "", n }, () => askReplyPicked(reply, choices[n - 1] ?? "", n));
      }
    }
    for (const l of ["ja", "ja-JP", "ja_JP.UTF-8", "JA", "jaa", "en-US", "EN@x", "en.", "e", "", "C", "POSIX", "fr_FR"]) rec("askLangOfLocale", l, () => askLangOfLocale(l));
    const RESOLVE: { flag?: string; env?: Record<string, string>; readers?: (string | undefined)[]; content?: string[] }[] = [
      { flag: "en" }, { flag: " JA " }, { flag: "fr" }, { flag: "  ", env: { SLACK_HUB_LANG: "ja" } }, { env: { SLACK_HUB_LANG: "xx" } },
      { env: { SLACK_HUB_LANG: "", SLACK_TERM_LANG: "ja" } }, { env: { SLACK_TERM_LANG: "EN" } }, { readers: ["ja-JP", "ja"] }, { readers: ["ja-JP", "en-US"] },
      { readers: [undefined, "ja"], content: ["hello"] }, { readers: ["fr"], content: ["こんにちは"] }, { content: ["<@U1> :smile: https://x.example/日本"] },
      { content: ["123", "!!"], env: { LANG: "ja_JP.UTF-8" } }, { content: ["123"], env: { LC_ALL: "", LC_MESSAGES: "en_US", LANG: "ja_JP" } }, { content: ["漢字"] }, { content: ["ｶﾀｶﾅ"] }, { content: [] },
    ];
    for (const r of RESOLVE) rec("askResolveLang", r, () => askResolveLang({ flag: r.flag, readerLocales: r.readers ?? [], content: r.content ?? [] }, r.env ?? {}));
    for (const [prev, elapsed] of [[0, 0], [1000, 500], [4000, 1000], [5000, 119_999], [5000, 120_000], [15000, 200_000], [20000, 999_999]]) rec("askNextPollDelay", [prev, elapsed], () => askNextPollDelay(prev!, elapsed!));
    const POLLS: { question: string; body: string; choices: string[]; multi: boolean; deadline: string; invalid: string[] }[] = [
      { question: "Lunch?", body: "", choices: ["ramen", "soba"], multi: false, deadline: "", invalid: [] },
      { question: "Which\ndays?", body: "context", choices: ["mon\nday", "tue", "wed"], multi: true, deadline: "Friday 18:00", invalid: ["U1"] },
      { question: "q", body: "", choices: ["a", "b"], multi: false, deadline: "next\nweek", invalid: ["U00000002", "U00000003"] },
      { question: "q", body: "", choices: [], multi: false, deadline: "", invalid: [] },
      { question: "q", body: "", choices: Array.from({ length: 11 }, (_, i) => `${i}`), multi: false, deadline: "", invalid: [] },
      { question: "q", body: "", choices: Array.from({ length: 10 }, (_, i) => `c${i}`), multi: false, deadline: "", invalid: [] },
    ];
    const pollTexts: string[] = [];
    for (const p of POLLS) {
      rec("pollBuildText", p, () => pollBuildText(p.question, p.body, p.choices, { multi: p.multi, deadline: p.deadline, invalid: p.invalid }));
      try {
        const t = pollBuildText(p.question, p.body, p.choices, { multi: p.multi, deadline: p.deadline, invalid: p.invalid });
        pollTexts.push(t, t.replace(/:one:/g, "1️⃣"), t.replace(/^:ballot_box_with_ballot: /, ""), t.replace(/\n\n:one:/, "\n:one:"), t.replace(/_締切: [^\n]*_/, "_締切: _"));
      } catch { /* refused */ }
    }
    const TALLIES = [[{ choice: "ramen", count: 3 }, { choice: "soba", count: 0 }], [{ choice: "a\nb", count: 1 }, { choice: "c", count: 1 }, { choice: "d", count: 12 }], [{ choice: "x", count: 0 }]];
    for (const t of TALLIES) {
      rec("pollBuildClosedText", { question: "Lunch?", tallies: t }, () => pollBuildClosedText("Lunch?", t));
      rec("pollFormatTallies", t, () => pollFormatTallies(t));
      pollTexts.push(pollBuildClosedText("Lunch?", t));
    }
    pollTexts.push(":bar_chart: *q*\n_投票終了_\n\n:one: ×2  a\n:three: ×1  c", ":bar_chart: *q*\n\n:one: × 2 a", ":bar_chart: *q*", ":bar_chart: *q*\n1️⃣ ×007  a\r");
    for (const t of pollTexts) rec("pollParseMessage", t, () => pollParseMessage(t));
    for (const t of ["a\n b", "a \t\n\n  b\nc", "x\u2028\ny", "no break  here", "\n", " \ufeff\n\u00a0"]) rec("askFlatten", t, () => askFlatten(t));
    for (const t of PRONOUN_INPUTS) rec("pronounMatches", t, () => pronounMatches(t));
    const REACTIONS = [
      { name: "one", users: ["U1", "U2", "U9"] }, { name: "two", users: ["U2", "U3"] }, { name: "three", users: ["U4"] }, { name: "one", users: ["U5"] }, { name: "eyes", users: ["U6"] },
    ];
    for (const multi of [false, true]) {
      for (const choices of [["a", "b"], ["a", "b", "c"], ["a", "b", "c", "d"]]) rec("pollTally", { choices, reactions: REACTIONS, exclude: ["U9"], multi }, () => pollTally(choices, REACTIONS, new Set(["U9"]), multi));
    }
    rec("pollTally", { choices: ["a", "b"], reactions: [{ name: "one", users: ["U1", "U1"] }, { name: "two", users: ["U2"] }], exclude: [], multi: false }, () => pollTally(["a", "b"], [{ name: "one", users: ["U1", "U1"] }, { name: "two", users: ["U2"] }], new Set(), false));
    // --multi with the ☑️ submit pill, and the per-voter record --close writes.
    for (const p of [
      { question: "Days?", body: "", choices: ["mon", "tue", "wed"], multi: true, submit: true, deadline: "", invalid: [] },
      { question: "q", body: "b", choices: ["a", "b"], multi: true, submit: true, deadline: "Fri", invalid: ["U00000002"] },
      { question: "q", body: "", choices: ["a", "b"], multi: false, submit: true, deadline: "", invalid: [] },
    ]) {
      rec("pollBuildText", p, () => pollBuildText(p.question, p.body, p.choices, { multi: p.multi, submit: p.submit, deadline: p.deadline, invalid: p.invalid }));
      const t = pollBuildText(p.question, p.body, p.choices, { multi: p.multi, submit: p.submit, deadline: p.deadline, invalid: p.invalid });
      for (const v of [t, t.replace(/:one:/g, "1️⃣"), t.replace(/\n\n:one:/, "\n:one:")]) rec("pollParseMessage", v, () => pollParseMessage(v));
    }
    const SUBMIT = [...REACTIONS, { name: "ballot_box_with_check", users: ["U2", "U4", "U9", "U7"] }];
    for (const choices of [["a", "b"], ["a", "b", "c"]]) {
      rec("pollTally", { choices, reactions: SUBMIT, exclude: ["U9"], multi: true, submit: true }, () => pollTally(choices, SUBMIT, new Set(["U9"]), true, true));
      rec("pollTally", { choices, reactions: REACTIONS, exclude: ["U9"], multi: true, submit: true }, () => pollTally(choices, REACTIONS, new Set(["U9"]), true, true));
    }
    for (const voters of [[["U1", "U2"], ["U2"], []], [[], [], []], [["U3"], ["U1", "U3"], ["U3", "U3"]]]) {
      const t = [{ choice: "ramen", count: voters[0]!.length }, { choice: "soba", count: voters[1]!.length }, { choice: "udon", count: voters[2]!.length }];
      rec("pollBuildClosedText", { question: "Lunch?", tallies: t, voters }, () => pollBuildClosedText("Lunch?", t, voters));
      const closed = pollBuildClosedText("Lunch?", t, voters);
      rec("pollParseMessage", closed, () => pollParseMessage(closed));
    }
    const TICKS = [
      "⬜ 1. a\n⬜ 2. b", "⬜️1. a\n✅ 2. b", ":white_large_square: 3. x", "✅ 1. done\n:white_check_mark:2. done", "nothing", "⬜ 01. a\n⬜ 1. b", "⬜ 1. a\n⬜  1. again",
      "⬜\t7.", "⬜ 1.5. odd", "⬜ 99999999999999999999. big",
    ];
    for (const t of TICKS) for (const n of [undefined, 1, 2, 3, 7, 1e20, 0]) rec("tickText", { text: t, n: n ?? null }, () => tickText(t, n));
    const LANES: [string, string, string | undefined][] = [
      ["[lane] hi", "new", "[lane]"], ["[lane@host-1] hi", "[lane] new", " [lane] "], ["[lane]\thi", "x", "[other]"], ["hi", "new", "[lane]"], ["[a.b] x", "y", "[a.b]"],
      ["[a.b] x", "y", "[a]"], ["[l] x", "y", "[l"], ["[l] x", "y", undefined], ["[l@toolonghostname-xyz] x", "y", "[l]"], ["[l]   x", "[l@h] [l] y", "[l]"], ["[(x)] a", "b", "[(x)]"],
    ];
    for (const [o, n, p] of LANES) rec("keepLanePrefix", { original: o, next: n, lanePrefix: p ?? null }, () => keepLanePrefix(o, n, p));
  } finally {
    process.chdir(cwd);
    rmSync(dir, { recursive: true, force: true });
  }
  return out;
}

function copyOf(lang: AskLang) {
  const c = ASK_COPY[lang];
  return {
    ...Object.fromEntries(Object.entries(c).filter(([, v]) => typeof v === "string")),
    answeredVia: [c.answeredVia("reaction 1️⃣", "alice"), c.answeredVia("x", "")], howReaction: c.howReaction("2️⃣"), howReplyN: c.howReplyN(12),
    voidStamp: [c.voidStamp("why"), c.voidStamp("")], supersededBy: c.supersededBy("https://x.example"),
    pronounMatch: c.pronounMatch("choice 1", "you", "[you] check"), pronounMore: c.pronounMore(3),
    pronounChoice: c.pronounChoice(2),
  };
}
