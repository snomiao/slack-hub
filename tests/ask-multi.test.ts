// `slack ask --multi`: one answerer picks SEVERAL choices. A single-choice
// question treats two pills from one person as "not decided yet" (the
// invalid-ballot notice); a multi question takes every pill the answerer is on
// — but only once they press ☑️, because a selection still being made looks the
// same as a finished one. A reply naming the numbers ("1 3") settles it too.
// Everything runs against the mock Slack server — `ask` is a write command and
// must never be pointed at real Slack.

import { describe, test, expect, beforeAll, afterAll } from "./harness.ts";
import { spawn } from "node:child_process";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, dirname } from "node:path";
import { fileURLToPath } from "node:url";
import { startMock, type InlineFixtures } from "./mock.ts";
import {
  askBuildResolvedText, askBuildText, askMatchChoice, askMatchChoices, askParseMessage, askResolvedHow, askResolvedKeep,
  ASK_COPY, ASK_SUBMIT_MARKER,
} from "../ts/ask.ts";

const HERE = dirname(fileURLToPath(import.meta.url));
const TS_ENTRY = join(HERE, "..", "ts", "cli.ts");

const QTS = "1700000000.000100"; // ts the mock's chat.postMessage always returns
const SELF = "U00000001";
const BOB = "U00000BOB";
const ALICE = "U0000ALIC";
const CHAN = "C00000001";
const T = (n: number) => `1700000000.000${n}`; // all after QTS (…000100)

let tmpHome: string;
beforeAll(() => {
  tmpHome = mkdtempSync(join(tmpdir(), "slack-ask-multi-"));
});
afterAll(() => {
  rmSync(tmpHome, { recursive: true, force: true });
});

type RunResult = { exitCode: number; stdout: string; stderr: string };
function run(args: string[], baseUrl: string): Promise<RunResult> {
  const {
    SLACK_MCP_XOXP_TOKEN: _t, SLACK_TOKEN: _s, SLACK_BOT_TOKEN: _b, HOME: _h,
    SLACK_COOKIE: _c, SLACK_MCP_XOXD_COOKIE: _d, SLACK_WORKSPACE: _w, SLACK_HUB_ASK_EXPLAIN: _e,
    ...rest
  } = process.env as Record<string, string>;
  const env = { ...rest, HOME: tmpHome, SLACK_API_BASE: `${baseUrl}/api`, SLACK_MCP_XOXP_TOKEN: "xoxp-fake" };
  return new Promise((resolve, reject) => {
    const child = spawn("bun", ["run", TS_ENTRY, ...args], { cwd: tmpHome, env });
    let stdout = "";
    let stderr = "";
    child.stdout.on("data", (d: Buffer) => { stdout += String(d); });
    child.stderr.on("data", (d: Buffer) => { stderr += String(d); });
    child.on("close", (exitCode: number | null) => resolve({ exitCode: exitCode ?? -1, stdout, stderr }));
    child.on("error", reject);
  });
}

function extractCode(stderr: string): string {
  const m = stderr.match(/--code=([0-9a-f]{4})/);
  if (!m) throw new Error(`No --code found in stderr:\n${stderr}`);
  return m[1]!;
}

const AUTH = {
  "auth.test": { ok: true, user_id: SELF, user: "user1", team: "Acme", team_id: "T00000001", url: "https://acme.slack.com/" },
  "users.list__limit=200": {
    ok: true,
    members: [
      { id: SELF, name: "user1", real_name: "User One" },
      { id: BOB, name: "bob", real_name: "Bob" },
      { id: ALICE, name: "alice", real_name: "Alice" },
    ],
  },
  "users.info__user=U00000BOB": { ok: true, user: { id: BOB, name: "bob", is_bot: false, profile: { display_name: "bob" } } },
  "users.info__user=U0000ALIC": { ok: true, user: { id: ALICE, name: "alice", is_bot: false, profile: { display_name: "alice" } } },
};

const body = (q: { body: string }) => (q.body.startsWith("{") ? JSON.parse(q.body) : Object.fromEntries(new URLSearchParams(q.body)));
const named = (m: { requests: { method: string; body: string }[] }, method: string) => m.requests.filter((q) => q.method === method).map((q) => body(q));

const CHOICES = ["発送ロック", "URL リダイレクト", "ファイアウォール再スキャン"];
/** An open channel question, multi, addressed to bob, as the poll reads it. */
const Q = askBuildText(`<@${BOB}> どれをやる?`, "背景: 第 1 回の抜き取り", CHOICES, [], true, "ja", false, true);

function fx(text: string, reactions: unknown[], thread: unknown[] = []): InlineFixtures {
  const q = { type: "message", user: SELF, ts: QTS, text, reply_count: thread.length, reactions };
  const messages = [q];
  return {
    ...AUTH,
    [`conversations.history__channel=${CHAN}&inclusive=true&limit=1&oldest=${QTS}`]: { ok: true, messages },
    [`conversations.history__channel=${CHAN}&inclusive=true&limit=30&oldest=${QTS}`]: { ok: true, messages },
    [`conversations.history__channel=${CHAN}&limit=1`]: { ok: true, messages: [] },
    [`conversations.replies__channel=${CHAN}&limit=30&ts=${QTS}`]: { ok: true, messages: [q, ...thread] },
    [`conversations.replies__channel=${CHAN}&limit=100&ts=${QTS}`]: { ok: true, messages: [q, ...thread] },
    [`conversations.replies__channel=${CHAN}&limit=200&oldest=${QTS}&ts=${QTS}`]: { ok: true, messages: [q, ...thread] },
  };
}
const pill = (name: string, ...users: string[]) => ({ name, users: [SELF, ...users], count: users.length + 1 });
const reply = (ts: string, user: string, text: string) => ({ type: "message", user, ts, thread_ts: QTS, text });

describe("ask --multi format", () => {
  test("the multi instruction round-trips, in both languages, thread and here; `multi` is absent when false", () => {
    for (const lang of ["ja", "en"] as const) {
      for (const threadOnly of [true, false]) {
        const text = askBuildText(`<@${BOB}> どれ?`, "bg", CHOICES, [], threadOnly, lang, false, true);
        const c = ASK_COPY[lang];
        expect(text.split("\n").at(-1)).toBe(threadOnly ? c.instructionMultiThread : c.instructionMultiHere);
        expect(askParseMessage(text)).toEqual({ kind: "open", question: `<@${BOB}> どれ?`, body: "bg", reactable: CHOICES, overflow: [], threadOnly, lang, explain: false, multi: true });
        const single = askParseMessage(askBuildText(`<@${BOB}> どれ?`, "bg", CHOICES, [], threadOnly, lang));
        expect(single).toEqual({ kind: "open", question: `<@${BOB}> どれ?`, body: "bg", reactable: CHOICES, overflow: [], threadOnly, lang, explain: false });
        expect("multi" in single).toBe(false);
      }
    }
  });

  test("with --explain and with overflow choices it still reads back", () => {
    const many = Array.from({ length: 12 }, (_, i) => `c${i + 1}`);
    const text = askBuildText(`<@${BOB}> どれ?`, "", many.slice(0, 10), many.slice(10), true, "en", true, true);
    expect(askParseMessage(text)).toMatchObject({ kind: "open", reactable: many.slice(0, 10), overflow: ["c11", "c12"], explain: true, multi: true });
  });

  test("the instruction names ☑️ by its shortcode, the form Slack stores", () => {
    for (const lang of ["ja", "en"] as const) {
      expect(ASK_COPY[lang].instructionMultiThread).toContain(`:${ASK_SUBMIT_MARKER}:`);
      expect(ASK_COPY[lang].instructionMultiHere).toContain(`:${ASK_SUBMIT_MARKER}:`);
    }
  });

  test("a free-text question ignores multi (there is nothing to pick from)", () => {
    const text = askBuildText(`<@${BOB}> なぜ?`, "", [], [], true, "ja", false, true);
    expect(askParseMessage(text)).toEqual({ kind: "open", question: `<@${BOB}> なぜ?`, body: "", reactable: [], overflow: [], threadOnly: true, lang: "ja", explain: false });
  });

  test("✅ keeps every chosen line, in the body's order", () => {
    expect(askResolvedKeep(Q, [3, 1])).toEqual({ body: "背景: 第 1 回の抜き取り", chosenLine: `:one: ${CHOICES[0]}\n:three: ${CHOICES[2]}` });
    expect(askResolvedKeep(Q, 2)).toEqual({ body: "背景: 第 1 回の抜き取り", chosenLine: `:two: ${CHOICES[1]}` });
  });

  test("the resolved body reads back with every answer line", () => {
    const text = askBuildResolvedText(`<@${BOB}> どれ?`, { answer: `${CHOICES[0]}\n${CHOICES[2]}`, how: "リアクション 1️⃣ 3️⃣" }, "bob", "ja", askResolvedKeep(Q, [1, 3]));
    expect(askParseMessage(text)).toEqual({ kind: "resolved", question: `<@${BOB}> どれ?`, answer: `${CHOICES[0]}\n${CHOICES[2]}` });
  });
});

describe("askMatchChoices", () => {
  const ch = ["A", "B", "C", "D"];
  test.each([
    ["1 3", [1, 3]], ["1,3", [1, 3]], ["1、3", [1, 3]], ["１ ３", [1, 3]], ["1と3", [1, 3]], ["1 and 3", [1, 3]],
    ["1 &amp; 3", [1, 3]], ["2️⃣ 4️⃣", [2, 4]], [":two: :four:", [2, 4]], ["3 3 1", [1, 3]], ["(1) (3)", [1, 3]],
    ["3", [3]], ["B", [2]], ["2. B", [2]],
  ] as [string, number[]][])("%j picks %j", (r, want) => {
    expect(askMatchChoices(r, ch)).toEqual({ kind: "chosen", indexes: want });
  });
  test.each(["1 3 maybe", "1-3", "5 1", "12", "ok", "1 -"])("%j picks nothing", (r) => {
    expect(askMatchChoices(r, ch)).toEqual({ kind: "none" });
  });
  test("identical choice text stays ambiguous, as with one choice", () => {
    expect(askMatchChoices("same", ["same", "x", "same"])).toEqual({ kind: "ambiguous", indexes: [1, 3] });
  });
  test("a single-choice reply is read exactly as before", () => {
    expect(askMatchChoice("1 3", ch)).toEqual({ kind: "none" });
  });
});

describe("askResolvedHow", () => {
  test("a multi reply stamp lists its numbers; a single one is unchanged", () => {
    const stamp = (n: string) => `:white_check_mark: *q*\n${ASK_COPY.ja.answeredVia(ASK_COPY.ja.howReplyN(n), "")}\n\n> A`;
    expect(askResolvedHow(stamp("1, 3"))).toEqual({ byReply: true, ns: [1, 3] });
    expect(askResolvedHow(stamp("2"))).toEqual({ byReply: true, n: 2 });
  });
});

describe("ask --multi (CLI)", { timeout: 90_000 }, () => {
  test("seeds ☑️ between the pills and ➕, and the gate says so", async () => {
    const m = await startMock({ inline: { ...AUTH } });
    try {
      const base = ["ask", "#chan", "@bob どれをやる?", ...CHOICES, "--channel-id", CHAN, "--multi"];
      const dry = await run(base, m.baseUrl);
      expect(dry.stdout + dry.stderr).toContain("Multiple: any number of choices");
      const r = await run([...base, `--code=${extractCode(dry.stderr)}`], m.baseUrl);
      expect(r.exitCode).toBe(0);
      expect(named(m, "reactions.add").map((b) => b.name)).toEqual(["one", "two", "three", ASK_SUBMIT_MARKER, "heavy_plus_sign"]);
      const text = named(m, "chat.postMessage")[0]!.text as string;
      expect(askParseMessage(text)).toMatchObject({ kind: "open", multi: true, reactable: CHOICES });
    } finally {
      await m.stop();
    }
  });

  test("--multi needs at least two choices", async () => {
    const m = await startMock({ inline: { ...AUTH } });
    try {
      const r = await run(["ask", "#chan", "@bob どれ?", "A", "--channel-id", CHAN, "--multi"], m.baseUrl);
      expect(r.exitCode).toBe(3);
      expect(r.stderr).toContain("--multi");
      expect(named(m, "chat.postMessage").length).toBe(0);
    } finally {
      await m.stop();
    }
  });

  test("pills without ☑️ settle nothing — and raise no invalid-ballot notice", async () => {
    const m = await startMock({ inline: fx(Q, [pill("one", BOB), pill("two"), pill("three", BOB), pill(ASK_SUBMIT_MARKER), pill("heavy_plus_sign")]) });
    try {
      const r = await run(["ask", "--waitFor", `${CHAN}:${QTS}`, "--timeout", "0"], m.baseUrl);
      expect(r.exitCode).toBe(2);
      expect(r.stdout).toBe("");
      expect(named(m, "chat.update").length).toBe(0);
    } finally {
      await m.stop();
    }
  });

  test("pills + ☑️: every chosen choice, one per line; --json adds answers and choices; ✅ keeps them", async () => {
    const m = await startMock({ inline: fx(Q, [pill("one", BOB), pill("two"), pill("three", BOB), pill(ASK_SUBMIT_MARKER, BOB), pill("heavy_plus_sign")]) });
    try {
      const r = await run(["ask", "--waitFor", `${CHAN}:${QTS}`, "--timeout", "0", "--json"], m.baseUrl);
      expect(r.exitCode).toBe(0);
      const o = JSON.parse(r.stdout.trim());
      expect(o.status).toBe("answered");
      expect(o.answer).toBe(`${CHOICES[0]}\n${CHOICES[2]}`);
      expect(o.answers).toEqual([CHOICES[0], CHOICES[2]]);
      expect(o.choices).toEqual([1, 3]);
      expect(o.who).toBe(BOB);
      const text = named(m, "chat.update")[0]!.text as string;
      expect(askParseMessage(text)).toMatchObject({ kind: "resolved", answer: `${CHOICES[0]}\n${CHOICES[2]}` });
      expect(text).toContain(`:one: ${CHOICES[0]}\n:three: ${CHOICES[2]}`);
      expect(text).not.toContain(CHOICES[1]);
      expect(named(m, "reactions.remove").map((b) => b.name)).toEqual(expect.arrayContaining(["one", "two", "three", ASK_SUBMIT_MARKER]));
    } finally {
      await m.stop();
    }
    // Plain mode: the answer alone on stdout, one choice per line.
    const m2 = await startMock({ inline: fx(Q, [pill("one", BOB), pill("three", BOB), pill(ASK_SUBMIT_MARKER, BOB)]) });
    try {
      const r = await run(["ask", "--waitFor", `${CHAN}:${QTS}`, "--timeout", "0"], m2.baseUrl);
      expect(r.exitCode).toBe(0);
      expect(r.stdout).toBe(`${CHOICES[0]}\n${CHOICES[2]}\n`);
    } finally {
      await m2.stop();
    }
  });

  test("☑️ with no pill is not an answer", async () => {
    const m = await startMock({ inline: fx(Q, [pill("one"), pill(ASK_SUBMIT_MARKER, BOB)]) });
    try {
      const r = await run(["ask", "--waitFor", `${CHAN}:${QTS}`, "--timeout", "0"], m.baseUrl);
      expect(r.exitCode).toBe(2);
      expect(r.stderr).toContain("with no choice selected");
    } finally {
      await m.stop();
    }
  });

  test("a reply naming the numbers settles it", async () => {
    const m = await startMock({ inline: fx(Q, [pill("one"), pill("two"), pill("three")], [reply(T(200), BOB, "1、3")]) });
    try {
      const r = await run(["ask", "--waitFor", `${CHAN}:${QTS}`, "--timeout", "0", "--json"], m.baseUrl);
      expect(r.exitCode).toBe(0);
      const o = JSON.parse(r.stdout.trim());
      expect(o.choices).toEqual([1, 3]);
      expect(o.answers).toEqual([CHOICES[0], CHOICES[2]]);
      const text = named(m, "chat.update")[0]!.text as string;
      expect(askResolvedHow(text)).toEqual({ byReply: true, ns: [1, 3] });
    } finally {
      await m.stop();
    }
  });

  test("two submitters who disagree are a split: wait, do not guess; agreeing submitters settle it", async () => {
    const here = askBuildText(`<!here> どれをやる?`, "", CHOICES, [], true, "ja", false, true);
    const m = await startMock({ inline: fx(here, [pill("one", BOB, ALICE), pill("three", BOB), pill(ASK_SUBMIT_MARKER, BOB, ALICE)]) });
    try {
      const r = await run(["ask", "--waitFor", `${CHAN}:${QTS}`, "--timeout", "0"], m.baseUrl);
      expect(r.exitCode).toBe(2);
      expect(r.stderr).toContain("submitted selections differ");
      expect(named(m, "chat.update").length).toBe(0);
    } finally {
      await m.stop();
    }
    const m2 = await startMock({ inline: fx(here, [pill("one", BOB, ALICE), pill("three", BOB, ALICE), pill(ASK_SUBMIT_MARKER, BOB, ALICE)]) });
    try {
      const r = await run(["ask", "--waitFor", `${CHAN}:${QTS}`, "--timeout", "0"], m2.baseUrl);
      expect(r.exitCode).toBe(0);
      expect(r.stdout).toBe(`${CHOICES[0]}\n${CHOICES[2]}\n`);
    } finally {
      await m2.stop();
    }
  });

  test("a single-choice question is untouched: two pills from one person are still not an answer", async () => {
    const single = askBuildText(`<@${BOB}> どれをやる?`, "", CHOICES, [], true, "ja");
    const m = await startMock({ inline: fx(single, [pill("one", BOB), pill("three", BOB), pill(ASK_SUBMIT_MARKER, BOB)]) });
    try {
      const r = await run(["ask", "--waitFor", `${CHAN}:${QTS}`, "--timeout", "0"], m.baseUrl);
      expect(r.exitCode).toBe(2);
      expect(r.stdout).toBe("");
    } finally {
      await m.stop();
    }
  });
});
