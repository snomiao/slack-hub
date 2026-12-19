// Parity: `pinlog new|set|note|get|ls|pin` and the reaction to-dos, `todo
// ls|set|flag|doctor` and `mytodo ls` (rs/src/{pinlog,readback,todo}.rs),
// against ts/cli.ts.
//
// Every case runs the binary with the real package as its root and
// RUSTIFY_HANDBACK_TRACE set, so an outcome equal to the TypeScript's is the
// binary's own (a hand-back would print the trace line).
//
// Most cases drop the quiet-hours clock (SLACK_QUIET_TZ=Invalid/Zone) and
// attribution (SLACK_HUB_ATTRIBUTION=off); the ones about them keep them. The
// HEAD's JST footer carries the minute of the run: the runner reads it as
// `<now> JST` (jstNow) in the preview, the request bodies and the sent log.
import { describe, expect } from "../harness.ts";
import { writeFileSync } from "node:fs";
import { join } from "node:path";
import {
  answers, caseTest, ENABLED, ROOT, RS_IMPL, SELF, TS_IMPL, all, dump, exits, has, native, page, run, same,
  type Case, type InlineFixtures, type Outcome,
} from "./runner.ts";

const QUIET = { SLACK_QUIET_TZ: "Invalid/Zone", SLACK_HUB_ATTRIBUTION: "off" };
const NATIVE_ENV = SELF ? {} : { SLACK_HUB_PACKAGE_ROOT: ROOT, RUSTIFY_HANDBACK_TRACE: "1" };
const quiet = (c: Case): Case => ({ ...c, env: { ...QUIET, ...c.env } });

/** TypeScript and binary on one case; the binary must not hand back. */
function nativeParity(title: string, cases: Case[]): void {
  describe.skipIf(!ENABLED)(title, () => {
    for (const c of cases) {
      caseTest(c, 60_000, async () => {
        const tsOut = await run(TS_IMPL, c);
        c.check?.(tsOut);
        expect(tsOut.signal).toBeNull();
        const rsOut = await run(RS_IMPL, c, NATIVE_ENV);
        dump(c.name, { ts: tsOut, rs: rsOut });
        same(rsOut, tsOut);
      });
    }
  });
}

// The code the TypeScript asks for, so a case can pass it: run once to read it.
async function codeFor(c: Case): Promise<string> {
  const o = await run(TS_IMPL, c);
  const m = /Rerun with --code=(\w+)/.exec(o.stderr);
  if (!m) throw new Error(`no code for ${c.name}: ${o.stderr}`);
  return m[1]!;
}

/** Cases that pass the code the gate asks for. */
function confirmed(title: string, cases: Case[]): void {
  describe.skipIf(!ENABLED)(title, () => {
    for (const c of cases) {
      caseTest(c, 90_000, async () => {
        const code = await codeFor(c);
        const cc = { ...c, args: [...c.args, `--code=${code}`] };
        const tsOut = await run(TS_IMPL, cc);
        c.check?.(tsOut);
        expect(tsOut.signal).toBeNull();
        const rsOut = await run(RS_IMPL, cc, NATIVE_ENV);
        dump(c.name, { ts: tsOut, rs: rsOut });
        same(rsOut, tsOut);
      });
    }
  });
}

const noRequests = (o: Outcome) => expect(o.requests).toEqual([]);
const called = (method: string, n = 1) => (o: Outcome) => expect(o.requests.filter((r) => r.method === method).length).toBe(n);
const notCalled = (method: string) => called(method, 0);
const bodyOf = (method: string, needle: string) => (o: Outcome) => expect(o.requests.filter((r) => r.method === method).map((r) => r.body).join("\n")).toContain(needle);

// ─────────────────────────────── fixtures ───────────────────────────────

const CH = "C00000001";
const HEAD_TS = "1700000000.000100";
const ID = `${CH}:${HEAD_TS}`;
const FOOTER = "_Pinlog · 最終更新 2026-10-08 15:00 JST · 更新はスレッドに_";
const HEAD_TEXT = `状態: 青\n- 見積: 済\n\n${FOOTER}`;
const ME = "U00000009";
const AUTH = { ok: true, user_id: ME, user: "me", team: "Acme", team_id: "T00000001", url: "https://acme.slack.com/", __headers: { "x-oauth-scopes": "chat:write,pins:write" } };
const BOT = "xoxb-bot";
const BOT_AUTH = { ok: true, user_id: "U000000B0", user: "deploy-bot", bot_id: "B000000B0", team: "Acme", url: "https://acme.slack.com/" };
const msgs = (m: unknown[], extra: Record<string, unknown> = {}) => ({ ok: true, messages: m, ...extra });
const LOG = [
  { ts: "1700000100.000200", thread_ts: HEAD_TS, user: "U00000002", text: "見積: 未 → 済" },
  { ts: "1700003700.000300", thread_ts: HEAD_TS, bot_profile: { name: "deploy-bot" }, text: "two\nlines &amp; &lt;b&gt;" },
  { ts: "1700007300.000400", thread_ts: HEAD_TS, user: "U00000002", text: "again" },
  { ts: "1700010900.000500", thread_ts: HEAD_TS, username: "hook", text: "via a hook" },
  { ts: "1700014500.000600", thread_ts: HEAD_TS, text: "\u001b[31mred\u001b[0m" },
  { ts: "1700018100.000700", thread_ts: HEAD_TS, user: "U00000003", text: "" },
];
const BASE: InlineFixtures = {
  "auth.test": AUTH,
  "conversations.info": { ok: true, channel: { id: CH, name: "gtm" } },
  "conversations.list": { ok: true, channels: [{ id: "C00000002", name: "random" }, { id: CH, name: "gtm" }] },
  "users.info__user=U00000002": { ok: true, user: { id: "U00000002", name: "bob", profile: { display_name: "Bob" } } },
  "users.info__user=U00000003": { ok: false, error: "user_not_found" },
  "conversations.replies": msgs([{ ts: HEAD_TS, user: ME, text: HEAD_TEXT, reply_count: 1 }, ...LOG]),
  "conversations.history": msgs([
    { ts: "1700000300.000300", user: "U00000002", text: "unrelated chatter" },
    { ts: HEAD_TS, user: ME, text: HEAD_TEXT, reply_count: 3, pinned_to: [CH] },
  ]),
};
const ON = (text: string, extra: InlineFixtures = {}): InlineFixtures => ({ ...BASE, "conversations.replies": msgs([{ ts: HEAD_TS, user: ME, text }]), ...extra });
const BOT_FX: InlineFixtures = { ...BASE, "auth.test": { __byAuth: { [`Bearer ${BOT}`]: BOT_AUTH, "*": AUTH } } };
const NO_BOARDS: InlineFixtures = { ...BASE, "conversations.history": msgs([{ ts: "1700000300.000300", user: "U00000002", text: "chatter" }]) };
const LONG = "x".repeat(40_001);
/** A command line Windows does not start: past its 32,767 characters. */
/** A pid that is always running and never ours: 1 (init) on Linux and
 *  macOS, 4 (the System process) on Windows, where 1 is no process at all. */
const LIVE = process.platform === "win32" ? 4 : 1;
const TOO_LONG_FOR_WINDOWS = { win32: "a command line past the 32,767 characters Windows takes" };
const ACME = { ".config/slack-cli/profiles.json": JSON.stringify({ profiles: { acme: { token: "xoxp-acme", team: "Acme", teamId: "T00000001", url: "https://acme.slack.com/", user: "me" } } }) };

// ─────────────────────────────── pinlog new ───────────────────────────────

const NEW: Case[] = [
  { name: "new: the gate", args: ["pinlog", "new", "#gtm", "状態: 青\\n1. 見積 — 未", "why it exists"], fixtures: BASE, check: all(exits(1), has("stdout", "--- New pinlog -------------------------------\n  From: @me (U00000009) — Acme\n  → #gtm (C00000001) — NEW top-level message, then pinned\n⚠ 1 board(s) already in this channel"), has("stdout", "  _Pinlog · 最終更新 <now> JST · 更新はスレッドに_\n--- Reason (first thread reply — notifies) ---\n  why it exists\n"), notCalled("chat.postMessage")) },
  { name: "new: the gate, no other boards", args: ["pinlog", "new", CH, "state"], fixtures: NO_BOARDS, check: has("stdout", "  (no other boards in the last 200 messages of this channel)\n") },
  { name: "new: the gate, a wrong code", args: ["pinlog", "new", CH, "state", "--code", "zzzz"], fixtures: NO_BOARDS, check: has("stderr", "Code mismatch (got zzzz, expected ") },
  { name: "new: the gate, the code given twice", args: ["pinlog", "new", CH, "state", "--code", "a", "--code", "b"], fixtures: NO_BOARDS, check: has("stderr", "Code mismatch (got a,b, expected ") },
  { name: "new: the gate, an empty code", args: ["pinlog", "new", CH, "state", "--code="], fixtures: NO_BOARDS, check: (o) => expect(o.stderr).not.toContain("Code mismatch") },
  { name: "new: a state carrying a footer has it replaced", args: ["pinlog", "new", CH, `old\n\n${FOOTER}`], fixtures: NO_BOARDS, check: (o) => expect(o.stdout).not.toContain("2026-10-08 15:00") },
  { name: "new: five of many boards listed", args: ["pinlog", "new", CH, "s"], fixtures: { ...BASE, "conversations.history": msgs([1, 2, 3, 4, 5, 6, 7].map((n) => ({ ts: `170000000${n}.000100`, text: `\n  board ${n} \u001b[1mbold\u001b[0m ${"long ".repeat(20)}\n\n${FOOTER}` }))) }, check: has("stdout", "⚠ 7 board(s) already") },
  { name: "new: boards found over pages", args: ["pinlog", "new", CH, "s"], fixtures: { ...BASE, "conversations.history__channel=C00000001&limit=200": msgs([{ ts: "1700000001.000100", text: `a\n${FOOTER}` }], { response_metadata: { next_cursor: "p2" } }), "conversations.history__channel=C00000001&cursor=p2&limit=199": msgs([{ ts: "1700000002.000100", text: `b\n${FOOTER}` }]) }, check: has("stdout", "⚠ 2 board(s)") },
  { name: "new: the clock, in quiet hours", args: ["pinlog", "new", CH, "s"], env: { SLACK_QUIET_TZ: null, SLACK_QUIET_START: "0", SLACK_QUIET_END: "24" }, fixtures: NO_BOARDS, check: has("stdout", "⚠ QUIET HOURS") },
  { name: "new: the clock, outside quiet hours", args: ["pinlog", "new", CH, "s"], env: { SLACK_QUIET_TZ: null, SLACK_QUIET_START: "0", SLACK_QUIET_END: "0" }, fixtures: NO_BOARDS, check: has("stdout", "🕐 <now> (Asia/Tokyo, sender — recipient's timezone unknown)") },
  { name: "new: a message, not a channel", args: ["pinlog", "new", `#gtm:${HEAD_TS}`, "s"], fixtures: BASE, check: all(exits(2), has("stderr", "To change an existing board:  slack pinlog set '#gtm:1700000000.000100' '<new state>' '<reason>'"), noRequests) },
  { name: "new: a board id, not a channel", args: ["pinlog", "new", ID, "s"], fixtures: BASE, check: all(exits(2), noRequests) },
  { name: "new: a permalink, not a channel", args: ["pinlog", "new", "https://acme.slack.com/archives/C00000001/p1700000000000100", "s"], fixtures: BASE, check: exits(2) },
  { name: "new: a quote in the target", args: ["pinlog", "new", `#it's:${HEAD_TS}`, "s"], fixtures: BASE, check: has("stderr", "'#it'\\''s:1700000000.000100'") },
  { name: "new: a bad ISO ts", args: ["pinlog", "new", "#gtm:2023-11-14T22:13:20", "s"], fixtures: BASE, check: all(exits(1), has("stderr", "Invalid message timestamp")) },
  { name: "new: an empty state", args: ["pinlog", "new", CH, "  \\n "], fixtures: BASE, check: all(exits(2), has("stderr", "Error: the initial state is empty — a board has to say something.")) },
  { name: "new: no state", args: ["pinlog", "new", CH], fixtures: BASE, check: all(exits(2), has("stderr", "Error: the state is required (positional or --file).")) },
  { name: "new: --file and two positionals", args: ["pinlog", "new", CH, "a", "b", "--file", "x"], fixtures: BASE, check: all(exits(2), has("stderr", "Error: with --file, pass only the reason after <channel>")) },
  { name: "new: --file", args: ["pinlog", "new", CH, "--file", "board.md", "the reason"], files: { "work/board.md": "\u{feff}from a file\n  line \\n two \xff\n\n\n" }, fixtures: NO_BOARDS, check: has("stdout", "from a file\n    line \\n two ÿ\n  \n  _Pinlog") },
  { name: "new: --file, bytes that are not UTF-8", args: ["pinlog", "new", CH, "--file", "bad.md"], build: (home) => writeFileSync(join(home, "work", "bad.md"), Buffer.from([0x61, 0xff, 0xfe, 0xe3, 0x81, 0x20, 0xc0, 0xaf, 0xed, 0xa0, 0x80, 0x0a])), fixtures: NO_BOARDS, check: has("stdout", "  a\ufffd\ufffd") },
  // yargs reads `--file -` as an empty --file and a positional `-`.
  { name: "new: --file - is an empty path", args: ["pinlog", "new", CH, "--file", "-"], stdin: "from stdin\n", fixtures: NO_BOARDS, check: all(exits(2), has("stderr", "Error: cannot read --file : ENOENT: no such file or directory, open\n")) },
  { name: "new: --file=-", args: ["pinlog", "new", CH, "--file=-", "why"], stdin: "\u{feff}from stdin\r\n\n", fixtures: NO_BOARDS, check: has("stdout", "  \u{feff}from stdin\n  \n") },
  { name: "new: --file=- from nothing", args: ["pinlog", "new", CH, "--file=-"], fixtures: NO_BOARDS, check: all(exits(2), has("stderr", "the initial state is empty")) },
  { name: "new: --file missing", args: ["pinlog", "new", CH, "--file", "nope.md"], fixtures: BASE, check: all(exits(2), has("stderr", "Error: cannot read --file nope.md: ENOENT: no such file or directory, open 'nope.md'"), noRequests) },
  { name: "new: --file empty", args: ["pinlog", "new", CH, "--file", ""], fixtures: BASE, check: all(exits(2), has("stderr", "Error: cannot read --file : ENOENT: no such file or directory, open\n")) },
  { name: "new: --file a directory", args: ["pinlog", "new", CH, "--file", "dir"], files: { "work/dir/": "" }, fixtures: BASE, check: all(exits(2), has("stderr", "EISDIR: illegal operation on a directory, read")) },
  { name: "new: a glued URL", args: ["pinlog", "new", CH, "see:https://x.example"], fixtures: BASE, check: all(exits(1), has("stderr", "Ambiguous URL boundary"), noRequests) },
  { name: "new: a glued URL in the reason", args: ["pinlog", "new", CH, "ok", "see:https://x.example"], fixtures: BASE, check: all(exits(1), noRequests) },
  { name: "new: a glued URL, allowed", args: ["pinlog", "new", CH, "see:https://x.example", "--allow-url-adjacent"], fixtures: NO_BOARDS, check: has("stderr", "⚠ Warning: Ambiguous URL boundary") },
  { name: "new: a trailing dot is only warned about", args: ["pinlog", "new", CH, "see https://x.example."], fixtures: NO_BOARDS, check: has("stderr", "⚠ URL ends in punctuation") },
  { name: "new: a state too long", skip: TOO_LONG_FOR_WINDOWS, args: ["pinlog", "new", CH, LONG], fixtures: BASE, check: all(exits(2), has("stderr", "Error: the HEAD (state + footer) is 40050 characters")) },
  { name: "new: a reason too long", skip: TOO_LONG_FOR_WINDOWS, args: ["pinlog", "new", CH, "s", LONG], fixtures: BASE, check: all(exits(2), has("stderr", "Error: the reason is 40001 characters; Slack truncates past 40000."), noRequests) },
  { name: "new: an unknown channel", args: ["pinlog", "new", "#nope", "s"], fixtures: BASE, check: all(exits(1), has("stderr", "channel not found: #nope")) },
  { name: "new: channel_not_found, friendly", args: ["pinlog", "new", "#gtm", "s"], fixtures: { ...BASE, "conversations.list": { ok: false, error: "channel_not_found" } }, check: has("stderr", "Error: channel not found — check the target.") },
  { name: "new: history refused", args: ["pinlog", "new", CH, "s"], fixtures: { ...BASE, "conversations.history": { ok: false, error: "missing_scope" } }, check: all(exits(1), has("stderr", "Error: token lacks the the required scope (needed for conversations.history?channel=C00000001&limit=200)")) },
  { name: "new: auth.test fails, the gate still renders", args: ["pinlog", "new", CH, "s"], fixtures: { ...NO_BOARDS, "auth.test": { ok: false, error: "invalid_auth" } }, check: has("stdout", "(unknown — auth.test failed)") },
  { name: "new: --as-bot without a bot token", args: ["pinlog", "new", CH, "s", "--as-bot"], fixtures: BASE, check: all(exits(1), noRequests) },
  { name: "new: --as-bot", args: ["pinlog", "new", CH, "s", "--as-bot"], env: { SLACK_BOT_TOKEN: BOT }, fixtures: BOT_FX, check: all(has("stdout", "@deploy-bot (U000000B0) — Acme [as bot]"), (o) => expect(o.requests.every((r) => r.auth === `Bearer ${BOT}`)).toBe(true)) },
  { name: "new: --as-bot -w, the bot's workspace", args: ["pinlog", "new", CH, "s", "--as-bot", "-w", "acme"], env: { SLACK_BOT_TOKEN: BOT }, files: ACME, fixtures: BOT_FX, check: all(exits(1), has("stdout", "[as bot]")) },
  { name: "new: --as-bot -w, another workspace", args: ["pinlog", "new", CH, "s", "--as-bot", "-w", "acme"], env: { SLACK_BOT_TOKEN: BOT }, files: ACME, fixtures: { ...BOT_FX, "auth.test": { __byAuth: { [`Bearer ${BOT}`]: { ...BOT_AUTH, url: "https://other.slack.com/" }, "*": AUTH } } }, check: all(exits(2), has("stderr", "Error: --as-bot acts with SLACK_BOT_TOKEN, which belongs to https://other.slack.com/, but -w acme is https://acme.slack.com/.\n  Drop -w, or set SLACK_BOT_TOKEN to that workspace's bot token.\n")) },
  { name: "new: --as-bot -w, auth.test fails", args: ["pinlog", "new", CH, "s", "--as-bot", "-w", "acme"], env: { SLACK_BOT_TOKEN: BOT }, files: ACME, fixtures: { ...BOT_FX, "auth.test": { __byAuth: { [`Bearer ${BOT}`]: BOT_AUTH, "*": { ok: false, error: "invalid_auth" } } } }, check: all(exits(1), has("stderr", "Slack error on auth.test: invalid_auth\n")) },
  { name: "new: a DM channel id", args: ["pinlog", "new", "D00000001", "s"], fixtures: { ...NO_BOARDS, "conversations.info": { ok: true, channel: { id: "D00000001", is_im: true, user: "U00000002" } } }, check: has("stdout", "  → @Bob (D00000001)") },
];
const NEW_DONE: Case[] = [
  { name: "new: posted, pinned, the reason in the thread", args: ["pinlog", "new", "#gtm", "状態: 青", "first\\nreason"], fixtures: NO_BOARDS, check: all(exits(0), has("stdout", `✓ Posted HEAD: ${ID}\n✓ Pinned\n✓ Reason posted in the thread (ts: ${HEAD_TS})\n`), bodyOf("chat.postMessage", `{"channel":"C00000001","text":"状態: 青\\n\\n_Pinlog · 最終更新 <now> JST · 更新はスレッドに_"}`), bodyOf("chat.postMessage", `{"channel":"C00000001","text":"first\\nreason","thread_ts":"${HEAD_TS}"}`), bodyOf("pins.add", `{"channel":"C00000001","timestamp":"${HEAD_TS}"}`)) },
  { name: "new: posted, no reason", args: ["pinlog", "new", CH, "s"], fixtures: NO_BOARDS, check: all(exits(0), called("chat.postMessage")) },
  { name: "new: posted, an empty reason", args: ["pinlog", "new", CH, "s", ""], fixtures: NO_BOARDS, check: all(exits(0), called("chat.postMessage")) },
  { name: "new: in quiet hours", args: ["pinlog", "new", CH, "s"], env: { SLACK_QUIET_TZ: null, SLACK_QUIET_START: "0", SLACK_QUIET_END: "24" }, fixtures: NO_BOARDS, check: has("stderr", "⚠ Quiet hours (JST): this new top-level post notified everyone who follows the channel.\n") },
  { name: "new: not pinned, no scope", args: ["pinlog", "new", CH, "s", "-w", "acme"], files: { ".config/slack-cli/profiles.json": JSON.stringify({ profiles: { acme: { token: "xoxp-acme", team: "Acme", teamId: "T00000001", url: "https://acme.slack.com/", user: "me" } } }) }, fixtures: { ...NO_BOARDS, "pins.add": { ok: false, error: "missing_scope" } }, check: all(exits(0), has("stderr", "⚠ NOT pinned: the user token lacks the pins:write scope.\n  The board works unpinned; pin it later with:  slack pinlog pin C00000001:1700000000.000100 -w 'acme'\n")) },
  { name: "new: not pinned, another error", args: ["pinlog", "new", CH, "s"], fixtures: { ...NO_BOARDS, "pins.add": { ok: false, error: "channel_not_found" } }, check: has("stderr", "⚠ NOT pinned: Error: channel not found — check the target..") },
  { name: "new: the HEAD refused", args: ["pinlog", "new", CH, "s"], fixtures: { ...NO_BOARDS, "chat.postMessage": { ok: false, error: "not_in_channel" } }, check: all(exits(1), has("stderr", "✗ HEAD was NOT posted: Slack error on chat.postMessage: not_in_channel\n"), notCalled("pins.add")) },
  { name: "new: the HEAD may have landed", args: ["pinlog", "new", "#gtm", "s", "--as-bot"], env: { SLACK_BOT_TOKEN: BOT }, fixtures: { ...BOT_FX, "conversations.history": msgs([]), "chat.postMessage": { ok: false, error: "internal_error" } }, check: has("stderr", "⚠ UNKNOWN whether the HEAD was posted: Slack error on chat.postMessage: internal_error\n  Check before retrying, or you will have two boards:  slack pinlog ls '#gtm' --as-bot\n") },
  { name: "new: the HEAD rate limited", args: ["pinlog", "new", CH, "s"], env: { SLACK_RATELIMIT_WAIT_SEC: "0" }, fixtures: { ...NO_BOARDS, "chat.postMessage": { __status: 429, __retryAfter: 7, ok: false } }, check: has("stderr", "✗ HEAD was NOT posted: Slack rate limited on chat.postMessage — retry after 7s") },
  { name: "new: the HEAD gets no answer that is JSON", args: ["pinlog", "new", CH, "s"], fixtures: { ...NO_BOARDS, "chat.postMessage": { __raw: "<html>", __status: 502 } }, check: has("stderr", "✗ HEAD was NOT posted: Slack error on chat.postMessage: the answer (HTTP 502) is not JSON") },
  { name: "new: no ts back", args: ["pinlog", "new", CH, "s"], fixtures: { ...NO_BOARDS, "chat.postMessage": { ok: true } }, check: all(exits(1), has("stderr", "✗ Slack accepted the post but returned no ts")) },
  { name: "new: the reason refused", args: ["pinlog", "new", CH, "s", "it's\\nwhy\\\\x"], fixtures: { ...NO_BOARDS, "chat.postMessage": { __sequence: [{ ok: true, ts: HEAD_TS }, { ok: false, error: "msg_too_long" }] } }, check: all(exits(1), has("stderr", "✗ The reason was NOT posted: Slack error on chat.postMessage: msg_too_long\n  The board IS posted. Retry just the reason (check the thread first):\n    slack pinlog note C00000001:1700000000.000100 'it'\\''s\\nwhy\\\\x' --code=")) },
  { name: "new: the reason may have landed", args: ["pinlog", "new", CH, "s", "why", "--allow-url-adjacent"], fixtures: { ...NO_BOARDS, "chat.postMessage": { __sequence: [{ ok: true, ts: HEAD_TS }, { ok: false, error: "fatal_error" }] } }, check: has("stderr", "⚠ UNKNOWN whether the reason was posted: Slack error on chat.postMessage: fatal_error") },
  { name: "new: metadata and a sent.sqlite row", args: ["pinlog", "new", CH, "s", "why"], env: { SLACK_HUB_ATTRIBUTION: null, SLACK_HUB_AGENT_CLI: "test-cli", SLACK_HUB_AGENT_PID: "4242", SLACK_HUB_AGENT_SESSION: "sess-1", SLACK_HUB_IDENTITY: "me" }, fixtures: NO_BOARDS, check: all(bodyOf("chat.postMessage", '"metadata":{"event_type":"slack_hub_sent","event_payload":{"kind":"send"'), (o) => expect(o.files[".config/slack-cli/sent.sqlite"]).toContain("<now> JST")) },
  { name: "new: --file=- posted", args: ["pinlog", "new", CH, "--file=-", "why"], stdin: "a\r\nb\n\n", fixtures: NO_BOARDS, check: bodyOf("chat.postMessage", '"text":"a\\r\\nb\\n\\n_Pinlog') },
  { name: "new: as the bot", args: ["pinlog", "new", CH, "s", "--as-bot"], env: { SLACK_BOT_TOKEN: BOT }, fixtures: { ...BOT_FX, "conversations.history": msgs([]), "pins.add": { ok: false, error: "missing_scope" } }, check: has("stderr", "the bot token lacks the pins:write scope") },
];

// ─────────────────────────────── pinlog set / note ───────────────────────────────

const LOCK = ".config/slack-cli/locks/pinlog-C00000001-1700000000.000100.lock";
const SET: Case[] = [
  { name: "set: the gate", args: ["pinlog", "set", ID, "状態: 黄\\n- 見積: 未", "見積: 済 → 未"], fixtures: BASE, check: all(exits(1), has("stdout", "--- Updating pinlog --------------------------\n  From: @me (U00000009) — Acme\n  → #gtm (C00000001), C00000001:1700000000.000100\n--- Current HEAD -----------------------------\n  状態: 青\n"), has("stdout", "--- Log reply (in the thread — notifies) -----\n  見積: 済 → 未\n---------------------------------------------\n"), notCalled("chat.update"), (o) => expect(o.files[".config/slack-cli/locks/"]).toBe("")) },
  { name: "set: unchanged state", args: ["pinlog", "set", ID, "状態: 青\\n- 見積: 済", "same"], fixtures: BASE, check: has("stdout", "⚠ The state text is unchanged — only the footer time moves.") },
  { name: "set: not a board", args: ["pinlog", "set", ID, "s", "r"], fixtures: ON("just a message"), check: all(exits(1), has("stderr", "is not a pinlog HEAD (no \"Pinlog · 最終更新\" footer).")) },
  { name: "set: --adopt", args: ["pinlog", "set", ID, "s", "r", "--adopt"], fixtures: ON("just a message"), check: has("stdout", "⚠ Adopting: this message has no pinlog footer yet") },
  { name: "set: a hand-edited footer is still one", args: ["pinlog", "set", ID, "s", "r"], fixtures: ON(`x\n${FOOTER.slice(1, -1)}  \n`), check: has("stdout", "--- Updating pinlog") },
  { name: "set: #chan:ts", args: ["pinlog", "set", `#gtm:${HEAD_TS}`, "s", "r"], fixtures: BASE, check: all(exits(1), has("stdout", "  → #gtm (C00000001), C00000001:1700000000.000100\n")) },
  { name: "set: a permalink", args: ["pinlog", "set", "https://acme.slack.com/archives/C00000001/p1700000000000100", "s", "r"], fixtures: BASE, check: exits(1) },
  { name: "set: a channel, not a board", args: ["pinlog", "set", "#gtm", "s", "r"], fixtures: BASE, check: all(exits(2), has("stderr", "Error: #gtm is a channel, not a board — pass the board's permalink, #chan:ts, or the id `new` printed (C…:ts). Boards in a channel:  slack pinlog ls '#gtm'\n"), noRequests) },
  { name: "set: no reason", args: ["pinlog", "set", ID, "s"], fixtures: BASE, check: all(exits(2), has("stderr", "Error: `pinlog set` needs the whole new state AND the reason")) },
  { name: "set: an empty reason", args: ["pinlog", "set", ID, "s", " "], fixtures: BASE, check: all(exits(2), has("stderr", "Error: the reason is required"), noRequests) },
  { name: "set: an empty state", args: ["pinlog", "set", ID, "\\n", "r"], fixtures: BASE, check: all(exits(2), has("stderr", "Error: the new state is required")) },
  { name: "set: --file", args: ["pinlog", "set", ID, "--file", "b.md", "r"], files: { "work/b.md": "from the file\n" }, fixtures: BASE, check: has("stdout", "  from the file\n") },
  { name: "set: --file and two positionals", args: ["pinlog", "set", ID, "a", "b", "--file", "b.md"], fixtures: BASE, check: all(exits(2), has("stderr", "after <board>")) },
  { name: "set: --file without a reason", args: ["pinlog", "set", ID, "--file", "b.md"], files: { "work/b.md": "x" }, fixtures: BASE, check: exits(2) },
  { name: "set: a log line too long", skip: TOO_LONG_FOR_WINDOWS, args: ["pinlog", "set", ID, "s", LONG], fixtures: BASE, check: all(exits(2), has("stderr", "Error: the log line is 40001 characters"), noRequests) },
  { name: "set: a new HEAD too long", skip: TOO_LONG_FOR_WINDOWS, args: ["pinlog", "set", ID, LONG, "r"], fixtures: BASE, check: all(exits(2), has("stderr", "Error: the new HEAD (state + footer) is 40050 characters")) },
  { name: "set: no message there", args: ["pinlog", "set", `${CH}:1700000999.000100`, "s", "r"], fixtures: BASE, check: all(exits(1), has("stderr", "Error: no message at ts=1700000999.000100 in C00000001.\n")) },
  { name: "set: replies refused", args: ["pinlog", "set", ID, "s", "r"], fixtures: { ...BASE, "conversations.replies": { ok: false, error: "missing_scope" } }, check: all(exits(1), has("stderr", "Error: token lacks the the required scope (needed for conversations.replies?channel=C00000001&ts=1700000000.000100&limit=1)")) },
  { name: "set: a glued URL in the state", args: ["pinlog", "set", ID, "x:https://a.example", "r"], fixtures: BASE, check: all(exits(1), noRequests) },
  { name: "set: the lock is held", args: ["pinlog", "set", ID, "s", "r"], files: { [LOCK]: `pid=${LIVE} since=2026-01-01T00:00:00.000Z nonce=abc123\n` }, fixtures: BASE, check: all(exits(1), has("stderr", `Error: another update of C00000001:1700000000.000100 is running (pid=${LIVE} since=2026-01-01T00:00:00.000Z). Re-run when it has finished`), notCalled("conversations.replies")) },
  { name: "set: a dead holder's lock is broken", args: ["pinlog", "set", ID, "s", "r"], files: { [LOCK]: "pid=999999999 since=x nonce=y\n" }, fixtures: BASE, check: all(exits(1), has("stdout", "--- Updating pinlog"), (o) => expect(o.files[LOCK]).toBeUndefined()) },
  { name: "set: an unreadable young lock", args: ["pinlog", "set", ID, "s", "r"], files: { [LOCK]: "garbage\n" }, fixtures: BASE, check: all(exits(1), has("stderr", "is running (garbage)")) },
  { name: "set: an empty young lock", args: ["pinlog", "set", ID, "s", "r"], files: { [LOCK]: "  \n" }, fixtures: BASE, check: has("stderr", "is running (another process)") },
  { name: "set: an unreadable old lock is broken", args: ["pinlog", "set", ID, "s", "r"], files: { [LOCK]: "garbage\n" }, ages: { [LOCK]: 200_000 }, fixtures: BASE, check: has("stdout", "--- Updating pinlog") },
  { name: "set: a breaker's mutex is in the way", args: ["pinlog", "set", ID, "s", "r"], files: { [LOCK]: "pid=999999999 since=x\n", [`${LOCK}.break`]: `pid=${LIVE} nonce=z\n` }, fixtures: BASE, check: all(exits(1), has("stderr", "is running (another process)")) },
  { name: "set: a dead breaker's mutex is cleared", args: ["pinlog", "set", ID, "s", "r"], files: { [LOCK]: "pid=999999999 since=x\n", [`${LOCK}.break`]: "pid=999999998 nonce=z\n" }, fixtures: BASE, check: exits(1) },
  { name: "set: --as-bot", args: ["pinlog", "set", ID, "s", "r", "--as-bot"], env: { SLACK_BOT_TOKEN: BOT }, fixtures: BOT_FX, check: has("stdout", "[as bot]") },
];
const SET_DONE: Case[] = [
  { name: "set: updated, read back, logged", args: ["pinlog", "set", ID, "状態: 🧭 黄 & <b>\\nhttps://x.example/a", "見積: 済 → 未"], rememberEdits: true, fixtures: BASE, check: all(exits(0), has("stdout", `✓ HEAD updated (read back: matches): ${ID}\n✓ Logged (ts: ${HEAD_TS})\n`), bodyOf("chat.update", `{"channel":"C00000001","ts":"${HEAD_TS}","text":"状態: 🧭 黄 & <b>\\nhttps://x.example/a\\n\\n_Pinlog · 最終更新 <now> JST · 更新はスレッドに_"}`), bodyOf("chat.postMessage", `{"channel":"C00000001","text":"見積: 済 → 未","thread_ts":"${HEAD_TS}"}`)) },
  { name: "set: the read-back is not JSON", args: ["pinlog", "set", ID, "🧭 R&D https://x.example", "r"], fixtures: { ...BASE, "conversations.replies": { __sequence: [msgs([{ ts: HEAD_TS, text: HEAD_TEXT }]), { __raw: "x" }] } }, check: all(exits(0), has("stderr", "⚠ HEAD updated, but it could not be read back to check: Slack error on conversations.replies?channel=C00000001&ts=1700000000.000100&limit=1: the answer (HTTP 200) is not JSON\n")) },
  { name: "set: Slack does not show what was sent", args: ["pinlog", "set", ID, `状態: 黄 ${"x".repeat(40)}`, "r"], fixtures: BASE, check: all(exits(3), has("stderr", "✗ HEAD was edited, but Slack does not show what was sent (char 4: sent \"状態: 黄 xxxxxxxxxxxxxxxxxxxxxxxxxxxx\", stored \"状態: 青 - 見積: 済 _Pinlog · 最終更新 2026-\").\n  The log reply was NOT posted. Check it:  slack pinlog get C00000001:1700000000.000100\n"), notCalled("chat.postMessage")) },
  { name: "set: the read-back does not return it", args: ["pinlog", "set", ID, "s", "r"], fixtures: { ...BASE, "conversations.replies": { __sequence: [msgs([{ ts: HEAD_TS, text: HEAD_TEXT }]), msgs([])] } }, check: all(exits(0), has("stderr", "⚠ HEAD updated, but the read-back did not return it, so it was not checked\n"), has("stdout", `✓ HEAD updated: ${ID}\n`)) },
  { name: "set: the read-back fails", args: ["pinlog", "set", ID, "s", "r"], fixtures: { ...BASE, "conversations.replies": { __sequence: [msgs([{ ts: HEAD_TS, text: HEAD_TEXT }]), { ok: false, error: "missing_scope" }] } }, check: all(exits(0), has("stderr", "⚠ HEAD updated, but it could not be read back to check: Error: token lacks the the required scope")) },
  { name: "set: shortcodes and links read back", args: ["pinlog", "set", ID, "🧭 R&D see https://x.example/a 1️⃣", "r"], fixtures: { ...BASE, "conversations.replies": { __sequence: [msgs([{ ts: HEAD_TS, text: HEAD_TEXT }]), { ok: true, messages: [{ ts: HEAD_TS, text: ":compass: R&amp;D see <https://x.example/a> :one:\n\n_Pinlog · 最終更新 <now> JST · 更新はスレッドに_", blocks: [{ type: "rich_text", elements: [{ type: "emoji", name: "compass", unicode: "1f9ed" }] }] }] }] } }, check: exits(3) },
  { name: "set: not the author", args: ["pinlog", "set", ID, "s", "r"], fixtures: { ...BASE, "chat.update": { ok: false, error: "cant_update_message" } }, check: all(exits(1), has("stderr", "✗ HEAD was NOT updated: Slack error on chat.update: cant_update_message\n  Only the HEAD's author can edit it — if the bot created this board, add --as-bot.\n  The log reply was NOT posted (a log line for a change the board may not show would be a lie).\n")) },
  { name: "set: the edit may have landed", args: ["pinlog", "set", ID, "s", "r", "-w", "acme"], files: { ".config/slack-cli/profiles.json": JSON.stringify({ profiles: { acme: { token: "xoxp-acme", team: "Acme", teamId: "T00000001", url: "https://acme.slack.com/", user: "me" } } }) }, fixtures: { ...BASE, "chat.update": { ok: false, error: "service_unavailable" } }, check: has("stderr", "⚠ UNKNOWN whether the HEAD was updated: Slack error on chat.update: service_unavailable\n  Check it first:  slack pinlog get C00000001:1700000000.000100 -w 'acme'\n") },
  { name: "set: the log line refused", args: ["pinlog", "set", ID, "s", "r"], rememberEdits: true, fixtures: { ...BASE, "chat.postMessage": { ok: false, error: "is_archived" } }, check: all(exits(1), has("stderr", "✗ Log reply was NOT posted: Slack error on chat.postMessage: is_archived\n  The HEAD IS updated — only the log line is missing.\n  Retry just the log line:\n    slack pinlog note C00000001:1700000000.000100 'r' --code=")) },
  { name: "set: the log line may have landed", args: ["pinlog", "set", ID, "s", "r", "--allow-url-adjacent"], rememberEdits: true, fixtures: { ...BASE, "chat.postMessage": { ok: false, error: "request_timeout" } }, check: has("stderr", "  Check the thread first (retrying a reply that landed notifies everyone twice):  slack pinlog get C00000001:1700000000.000100\n  Retry just the log line (only if it is not there):\n    slack pinlog note C00000001:1700000000.000100 'r' --allow-url-adjacent --code=") },
  { name: "set: metadata and two sent.sqlite rows", args: ["pinlog", "set", ID, "s", "r"], rememberEdits: true, env: { SLACK_HUB_ATTRIBUTION: null, SLACK_HUB_AGENT_CLI: "test-cli", SLACK_HUB_AGENT_PID: "4242", SLACK_HUB_AGENT_SESSION: "sess-1" }, fixtures: BASE, check: all(bodyOf("chat.update", '"kind":"edit"'), bodyOf("chat.postMessage", '"kind":"send"')) },
  { name: "set: in quiet hours", args: ["pinlog", "set", ID, "s", "r"], rememberEdits: true, env: { SLACK_QUIET_TZ: null, SLACK_QUIET_START: "0", SLACK_QUIET_END: "24" }, fixtures: BASE, check: has("stderr", "⚠ Quiet hours (JST): the log reply notified everyone following this thread — hold non-urgent updates until 08:00.\n") },
  { name: "set: as the bot, not the author", args: ["pinlog", "set", ID, "s", "r", "--as-bot"], env: { SLACK_BOT_TOKEN: BOT }, fixtures: { ...BOT_FX, "chat.update": { ok: false, error: "cant_update_message" } }, check: has("stderr", "  Only the HEAD's author can edit it.\n") },
  { name: "set: --file=-, updated", args: ["pinlog", "set", ID, "--file=-", "why"], stdin: "new state\n", rememberEdits: true, fixtures: BASE, check: exits(0) },
  { name: "set: --adopt, updated", args: ["pinlog", "set", ID, "s", "r", "--adopt"], rememberEdits: true, fixtures: ON("a hand-run board"), check: exits(0) },
];
const NOTE: Case[] = [
  { name: "note: the gate", args: ["pinlog", "note", ID, "still blocked\\n— chased X"], fixtures: BASE, check: all(exits(1), has("stdout", "--- Pinlog log reply (HEAD unchanged) --------\n  From: @me (U00000009) — Acme\n  → #gtm (C00000001), thread of C00000001:1700000000.000100\n  still blocked\n  — chased X\n---------------------------------------------\n")) },
  { name: "note: an empty reason", args: ["pinlog", "note", ID, ""], fixtures: BASE, check: all(exits(2), noRequests) },
  { name: "note: not a board", args: ["pinlog", "note", ID, "r"], fixtures: ON("plain"), check: exits(1) },
  { name: "note: a channel", args: ["pinlog", "note", "C00000001", "r"], fixtures: BASE, check: exits(2) },
];
const NOTE_DONE: Case[] = [
  { name: "note: logged", args: ["pinlog", "note", ID, "still blocked"], fixtures: BASE, check: all(exits(0), has("stdout", `✓ Logged (ts: ${HEAD_TS})\n`), notCalled("chat.update")) },
  { name: "note: refused", args: ["pinlog", "note", ID, "r"], fixtures: { ...BASE, "chat.postMessage": { ok: false, error: "not_in_channel" } }, check: all(exits(1), (o) => expect(o.stderr).not.toContain("HEAD IS updated")) },
];

// ─────────────────────────────── pinlog get / ls / pin ───────────────────────────────

const REPLIES_KEY = (cursor?: string) => `conversations.replies__channel=C00000001&${cursor ? `cursor=${cursor}&` : ""}limit=200&ts=${HEAD_TS}`;
const GET: Case[] = [
  { name: "get: the HEAD and its log", args: ["pinlog", "get", ID], fixtures: BASE, check: all(exits(0), has("stdout", "=== HEAD C00000001:1700000000.000100 ===\n状態: 青\n- 見積: 済\n\n_Pinlog"), has("stdout", "=== log (6) ===\n2023-11-15 07:15 JST  @Bob: 見積: 未 → 済\n2023-11-15 08:15 JST  @deploy-bot: two\n    lines & <b>\n"), has("stdout", "@hook: via a hook\n"), has("stdout", "@bot: red\n"), has("stdout", "@U00000003: \n"), called("users.info", 2)) },
  { name: "get: show", args: ["pinlog", "show", `#gtm:${HEAD_TS}`], fixtures: BASE, check: exits(0) },
  { name: "get: --json", args: ["pinlog", "get", ID, "--json"], fixtures: { ...BASE, "conversations.replies": msgs([{ ts: HEAD_TS, user: ME, text: HEAD_TEXT }, { ts: 1700000100.0002, user: 7, text: 5 }, { ts: "1700000200.000200" }, "x"]) }, check: all(exits(0), has("stdout", `{"id":"C00000001:1700000000.000100","isPinlog":true,"updated":"2026-10-08 15:00 JST","complete":true,"head":`), notCalled("users.info")) },
  { name: "get: not a board", args: ["pinlog", "get", ID], fixtures: ON("plain &amp; simple"), check: all(exits(0), has("stderr", "⚠ C00000001:1700000000.000100 has no \"Pinlog · 最終更新\" footer — showing it anyway, but it is not a pinlog HEAD.\n"), has("stdout", "plain & simple\n=== log (0) ===\n")) },
  { name: "get: not a board, --json", args: ["pinlog", "get", ID, "--json"], fixtures: ON("plain"), check: has("stdout", '"isPinlog":false,"updated":null') },
  { name: "get: every page", args: ["pinlog", "get", ID], fixtures: { ...BASE, [REPLIES_KEY()]: msgs([{ ts: HEAD_TS, text: HEAD_TEXT }, LOG[0]], { response_metadata: { next_cursor: "c2" } }), [REPLIES_KEY("c2")]: msgs([{ ts: HEAD_TS, text: HEAD_TEXT }, LOG[2]], { response_metadata: { next_cursor: "" } }) }, check: has("stdout", "=== log (2) ===") },
  { name: "get: incomplete after 50 pages", args: ["pinlog", "get", ID], fixtures: { ...BASE, "conversations.replies": msgs([{ ts: HEAD_TS, text: HEAD_TEXT }], { response_metadata: { next_cursor: "again" } }) }, check: all(has("stdout", "=== log (0 — INCOMPLETE: the newest entries are not shown) ===\n"), called("conversations.replies", 50)) },
  { name: "get: no HEAD", args: ["pinlog", "get", `${CH}:1700000999.000100`], fixtures: BASE, check: all(exits(1), has("stderr", "Error: no message at ts=1700000999.000100 in C00000001.")) },
  { name: "get: a channel", args: ["pinlog", "get", "#gtm"], fixtures: BASE, check: all(exits(2), noRequests) },
  { name: "get: refused", args: ["pinlog", "get", ID], fixtures: { ...BASE, "conversations.replies": { ok: false, error: "channel_not_found" } }, check: all(exits(1), has("stderr", "Error: channel not found — check the target.\n")) },
  { name: "get: an unknown #channel", args: ["pinlog", "get", `#nope:${HEAD_TS}`], fixtures: BASE, check: all(exits(1), has("stderr", "channel not found: #nope")) },
  { name: "get: --as-bot", args: ["pinlog", "get", ID, "--as-bot"], env: { SLACK_BOT_TOKEN: BOT }, fixtures: BOT_FX, check: (o) => expect(o.requests.every((r) => r.auth === `Bearer ${BOT}`)).toBe(true) },
];
const LS: Case[] = [
  { name: "ls: the boards", args: ["pinlog", "ls", "#gtm"], fixtures: { ...BASE, "conversations.history": msgs([{ ts: "1700000300.000300", text: "chatter" }, { ts: HEAD_TS, text: HEAD_TEXT, reply_count: 3, pinned_to: [CH] }, { ts: "1699999999.000100", text: `\n\n  first \u001b[1mline\u001b[0m ${"long ".repeat(20)}\n${FOOTER}`, pinned_to: ["C00000002"], reply_count: "2" }, { ts: "1699999998.000100", text: 5 }]) }, check: all(exits(0), has("stdout", `📌 ${ID}  updated 2026-10-08 15:00 JST  log 3\n     状態: 青\n`), notCalled("conversations.info")) },
  { name: "ls: list, by id", args: ["pinlog", "list", CH], fixtures: BASE, check: all(exits(0), called("conversations.info")) },
  { name: "ls: none in what was looked at", args: ["pinlog", "ls", CH], fixtures: NO_BOARDS, check: has("stdout", "No pinlogs in the last 1 messages of #gtm (C00000001).\n") },
  { name: "ls: none, at the limit", args: ["pinlog", "ls", CH, "-n", "1"], fixtures: NO_BOARDS, check: has("stdout", "No pinlogs in the last 1 messages of #gtm (C00000001). (Older ones: --limit 2)\n") },
  { name: "ls: a fractional limit", args: ["pinlog", "ls", CH, "--limit", "0.5"], fixtures: NO_BOARDS, check: has("stdout", "(Older ones: --limit 1)") },
  { name: "ls: a zero limit", args: ["pinlog", "ls", CH, "--limit", "0"], fixtures: NO_BOARDS, check: has("stdout", "No pinlogs in the last 1 messages of #gtm (C00000001). (Older ones: --limit 0)") },
  // Given twice: NaN to Math.min and the comparisons (rs/src/cli.rs number).
  { name: "ls: a limit given twice", args: ["pinlog", "ls", CH, "-n", "1", "-n", "2"], fixtures: NO_BOARDS },
  { name: "ls: over pages", args: ["pinlog", "ls", CH, "-n", "3"], fixtures: { ...BASE, "conversations.history__channel=C00000001&limit=3": msgs([{ ts: "1700000001.000100", text: `a\n${FOOTER}` }, { ts: "1700000002.000100", text: "b" }], { response_metadata: { next_cursor: "p2" } }), "conversations.history__channel=C00000001&cursor=p2&limit=1": msgs([{ ts: "1700000003.000100", text: `c\n${FOOTER}` }], { response_metadata: { next_cursor: "p3" } }) }, check: all(has("stdout", "  C00000001:1700000003.000100  updated 2026-10-08 15:00 JST  log 0\n"), called("conversations.history", 2)) },
  { name: "ls: a board, not a channel", args: ["pinlog", "ls", ID], fixtures: BASE, check: all(exits(2), has("stderr", "Error: `pinlog ls` takes a channel. For one board:  slack pinlog get 'C00000001:1700000000.000100'\n")) },
  { name: "ls: a message", args: ["pinlog", "ls", `#gtm:${HEAD_TS}`], fixtures: BASE, check: exits(2) },
  { name: "ls: history refused", args: ["pinlog", "ls", CH], fixtures: { ...BASE, "conversations.history": { ok: false, error: "not_in_channel" } }, check: all(exits(1), has("stderr", "Slack error on conversations.history?channel=C00000001&limit=200: not_in_channel")) },
];
const PIN: Case[] = [
  { name: "pin: pinned", args: ["pinlog", "pin", ID], fixtures: BASE, check: all(exits(0), has("stdout", `✓ Pinned ${ID}\n`), bodyOf("pins.add", `{"channel":"C00000001","timestamp":"${HEAD_TS}"}`)) },
  { name: "pin: already pinned", args: ["pinlog", "pin", `#gtm:${HEAD_TS}`], fixtures: { ...BASE, "pins.add": { ok: false, error: "already_pinned" } }, check: all(exits(0), has("stdout", `✓ Already pinned: ${ID}\n`)) },
  { name: "pin: refused", args: ["pinlog", "pin", ID], fixtures: { ...BASE, "pins.add": { ok: false, error: "missing_scope" } }, check: all(exits(1), has("stderr", "✗ NOT pinned: Error: token lacks the pins:write scope (needed for pins.add).")) },
  { name: "pin: a channel", args: ["pinlog", "pin", "#gtm"], fixtures: BASE, check: all(exits(2), noRequests) },
  { name: "pin: an unknown channel", args: ["pinlog", "pin", `#nope:${HEAD_TS}`], fixtures: BASE, check: all(exits(1), notCalled("pins.add")) },
];

// ─────────────────────────────── todo ls / mytodo ls ───────────────────────────────

const TASK = (n: number, extra: Record<string, unknown> = {}) => ({ type: "message", user: "U00000002", ts: `170000000${n}.000100`, text: `task ${n} <@U00000002>`, channel: { id: CH, name: "gtm" }, ...extra });
const SEARCH: InlineFixtures = { ...BASE, "search.messages": page([TASK(1), TASK(2, { channel: { id: "D00000001", is_im: true, name: "U00000002" } })]) };
const LIST: Case[] = [
  { name: "todo ls: anyone's open tasks", args: ["todo", "ls"], fixtures: SEARCH, check: all(exits(0), has("stderr", "(From: @me (U00000009) — Acme · matching anyone's reactions [has:])\n(query: has::pushpin: -has::white_check_mark: -has::no_entry_sign:)\n"), has("stdout", "task 1")) },
  { name: "todo list: --mine, stuck, in and from", args: ["todo", "list", "--mine", "--state", "stuck", "--in", "gtm", "--from", "bob"], fixtures: SEARCH, check: has("stderr", "(query: hasmy::pushpin: -hasmy::white_check_mark: -hasmy::no_entry_sign: (hasmy::exclamation: OR hasmy::thinking_face: OR hasmy::speech_balloon: OR hasmy::lock:) in:#gtm from:@bob)") },
  { name: "todo ls: untriaged, @in, from me", args: ["todo", "ls", "--state", "untriaged", "--in", "@bob", "--from", "me", "--shared"], fixtures: SEARCH, check: has("stderr", "in:@bob from:me)") },
  { name: "todo ls: each progress state", args: ["todo", "ls", "--state", "pending"], fixtures: SEARCH, check: has("stderr", "(query: has::hourglass_flowing_sand: -has::white_check_mark: -has::no_entry_sign: -has::eyes:)") },
  { name: "todo ls: done", args: ["todo", "ls", "--state", "done", "-n", "1"], fixtures: SEARCH, check: has("stderr", "(query: has::white_check_mark:)") },
  { name: "todo ls: --json", args: ["todo", "ls", "--json", "--count", "5"], fixtures: SEARCH, check: all(exits(0), has("stdout", '"matches": ['), (o) => expect(o.stderr).toBe(""), notCalled("auth.test")) },
  { name: "todo ls: empty --in and --from", args: ["todo", "ls", "--in", "", "--from", ""], fixtures: SEARCH, check: has("stderr", "(query: has::pushpin: -has::white_check_mark: -has::no_entry_sign:)") },
  { name: "todo ls: names from todo.json", args: ["todo", "ls", "--state", "stuck"], files: { ".config/slack-cli/todo.json": JSON.stringify({ marker: " :dart: ", progress: { done: "::tada::", doing: "  ", pending: 5 }, flags: { blocked: "no_entry" } }) }, fixtures: SEARCH, check: has("stderr", "(query: has::dart: -has::tada: -has::no_entry_sign: (has::exclamation: OR has::thinking_face: OR has::speech_balloon: OR has::no_entry:))") },
  { name: "todo ls: a broken todo.json", args: ["todo", "ls"], files: { ".config/slack-cli/todo.json": "{ nope" }, fixtures: SEARCH, check: has("stderr", "has::pushpin:") },
  { name: "todo ls: todo.json is null", args: ["todo", "ls"], files: { ".config/slack-cli/todo.json": "null" }, fixtures: SEARCH, check: has("stderr", "has::pushpin:") },
  { name: "todo ls: cache.json written", args: ["todo", "ls"], fixtures: SEARCH, check: (o) => expect(o.files[".config/slack-cli/cache.json"]).toContain('"value": "bob"') },
  { name: "todo ls: --no-cache", args: ["todo", "ls", "--no-cache"], fixtures: SEARCH, check: (o) => expect(o.files[".config/slack-cli/cache.json"]).toBeUndefined() },
  { name: "todo ls: auth.test fails", args: ["todo", "ls"], fixtures: { ...SEARCH, "auth.test": { ok: false, error: "invalid_auth" } }, check: has("stderr", "(From: (unknown — auth.test failed) · matching") },
  { name: "todo ls: search refused", args: ["todo", "ls"], fixtures: { ...SEARCH, "search.messages": { ok: false, error: "missing_scope" } }, check: all(exits(1), has("stderr", "Slack error on search.messages")) },
  { name: "todo ls: rate limited, retried, given up", args: ["todo", "ls"], env: { SLACK_RATELIMIT_WAIT_SEC: "0", NODE_ENV: "test" }, fixtures: { ...SEARCH, "search.messages": { __status: 429, __retryAfter: 2, ok: false } }, check: all(exits(1), has("stderr", "Warning: Slack rate limit hit on search.messages — backing off for 2s\n"), has("stderr", "Slack rate limit hit on search.messages — gave up after 3 retries. Try again in a minute.\n"), called("search.messages", 4)) },
  { name: "todo ls: rate limited once", args: ["todo", "ls"], env: { SLACK_RATELIMIT_WAIT_SEC: "0", NODE_ENV: "test" }, fixtures: { ...SEARCH, "search.messages": { __sequence: [{ __status: 429, __retryAfter: 1, ok: false }, page([TASK(3)])] } }, check: all(exits(0), has("stdout", "task 3")) },
  { name: "todo ls: a bot token falls back", args: ["todo", "ls", "-w", "bot"], files: { ".config/slack-cli/profiles.json": JSON.stringify({ profiles: { bot: { token: "xoxb-acme-bot", team: "Acme", teamId: "T00000001", url: "https://acme.slack.com/", user: "bot" }, alice: { token: "xoxp-acme-alice", team: "Acme", teamId: "T00000001", url: "https://acme.slack.com/", user: "alice" } } }) }, fixtures: { ...SEARCH, "search.messages": { __byAuth: { "Bearer xoxb-acme-bot": { ok: false, error: "not_allowed_token_type" }, "*": page([TASK(4)]) } } }, check: has("stderr", 'falling back to profile "alice"') },
  { name: "mytodo ls: your tasks", args: ["mytodo", "ls"], fixtures: SEARCH, check: all(exits(0), has("stderr", "· matching your reactions only [hasmy:])\n(query: hasmy::pushpin:")) },
  { name: "mytodo list: doing, --json", args: ["mytodo", "list", "--state", "doing", "--json"], fixtures: SEARCH, check: exits(0) },
];

// ─────────────────────────────── todo set / flag / doctor ───────────────────────────────

const T = `#gtm:${HEAD_TS}`;
const REACTIONS = (r: unknown): InlineFixtures => ({ ...BASE, "reactions.get": { ok: true, type: "message", message: { reactions: r } } });
const R = (name: string, users: string[] = [ME]) => ({ name, users, count: users.length });
const SET_TODO: Case[] = [
  { name: "todo set: from nothing", args: ["todo", "set", T, "doing"], fixtures: REACTIONS([R("pushpin")]), check: all(exits(0), has("stdout", `✓ doing :eyes: (ts: ${HEAD_TS})\n`), bodyOf("reactions.add", `{"channel":"C00000001","timestamp":"${HEAD_TS}","name":"eyes"}`), notCalled("reactions.remove")) },
  { name: "todo set: from pending to done", args: ["todo", "set", T, "done"], fixtures: REACTIONS([R("pushpin"), R("hourglass_flowing_sand"), R("eyes", ["U00000002"])]), check: all(has("stdout", "✓ done :white_check_mark: (ts: 1700000000.000100), removed :hourglass_flowing_sand:\n"), called("reactions.remove")) },
  { name: "todo set: already there", args: ["todo", "set", T, "done"], fixtures: REACTIONS([R("white_check_mark")]), check: all(exits(0), has("stdout", `= Already done (ts: ${HEAD_TS})\n`), notCalled("reactions.add")) },
  { name: "todo set: there, and another to retire", args: ["todo", "set", T, "doing"], fixtures: REACTIONS([R("eyes"), R("no_entry_sign"), R("hourglass_flowing_sand")]), check: all(has("stdout", "removed :no_entry_sign: :hourglass_flowing_sand:"), notCalled("reactions.add"), called("reactions.remove", 2)) },
  { name: "todo set: a remove fails", args: ["todo", "set", T, "dropped"], fixtures: { ...REACTIONS([R("eyes"), R("white_check_mark")]), "reactions.remove": { __sequence: [{ ok: true }, { ok: false, error: "no_reaction" }] } }, check: all(exits(0), has("stdout", "removed :white_check_mark:\n"), has("stderr", "⚠ :eyes: could not be removed — this message now carries more than one progress reaction. Readers collapse by priority so nothing is lost; repair with:  slack todo doctor --in <#chan> --fix\n")) },
  { name: "todo set: no reactions", args: ["todo", "set", T, "pending"], fixtures: { ...BASE, "reactions.get": { ok: true, message: {} } }, check: exits(0) },
  { name: "todo set: odd reactions", args: ["todo", "set", T, "pending"], fixtures: REACTIONS([5, { name: 7, users: [9] }, { users: "x" }]), check: exits(0) },
  { name: "todo set: the add fails", args: ["todo", "set", T, "done"], fixtures: { ...REACTIONS([]), "reactions.add": { ok: false, error: "invalid_name" } }, check: all(exits(1), has("stderr", "Error: not a valid emoji shortcode")) },
  { name: "todo set: reactions.get refused", args: ["todo", "set", T, "done"], fixtures: { ...BASE, "reactions.get": { ok: false, error: "message_not_found" } }, check: all(exits(1), has("stderr", "Error: no message found at that timestamp in the channel")) },
  { name: "todo set: no ts", args: ["todo", "set", "#gtm", "done"], fixtures: BASE, check: all(exits(2), has("stderr", "Error: target must embed a message ts (e.g. #chan:1700000000.000100 or a Slack permalink URL)\n"), noRequests) },
  { name: "todo set: a bad ISO ts", args: ["todo", "set", "#gtm:2023-11-14T22:13:20", "done"], fixtures: BASE, check: all(exits(1), has("stderr", "Invalid message timestamp")) },
  { name: "todo set: --channel-id", args: ["todo", "set", `#x:${HEAD_TS}`, "done", "--channel-id", "C00000002"], fixtures: REACTIONS([]), check: notCalled("conversations.list") },
  { name: "todo set: a permalink", args: ["todo", "set", "https://acme.slack.com/archives/C00000001/p1700000000000100", "done"], fixtures: REACTIONS([]), check: notCalled("conversations.list") },
  { name: "todo set: the channel from cache.json", args: ["todo", "set", T, "done"], files: { ".config/slack-cli/cache.json": JSON.stringify({ channels: { "T00000001\t#gtm": { value: "C00000005", expires: 9e15 } }, users: {} }) }, fixtures: REACTIONS([]), check: all(notCalled("conversations.list"), bodyOf("reactions.add", '"channel":"C00000005"')) },
  { name: "todo set: --no-cache", args: ["todo", "--no-cache", "set", T, "done"], files: { ".config/slack-cli/cache.json": JSON.stringify({ channels: { "T00000001\t#gtm": { value: "C00000005", expires: 9e15 } }, users: {} }) }, fixtures: REACTIONS([]), check: called("conversations.list") },
  { name: "todo set: an unknown channel", args: ["todo", "set", `#nope:${HEAD_TS}`, "done"], fixtures: BASE, check: all(exits(1), has("stderr", "channel not found: #nope")) },
  { name: "todo set: auth.test fails", args: ["todo", "set", `${"https://acme.slack.com/archives/C00000001/p1700000000000100"}`, "done"], fixtures: { ...REACTIONS([]), "auth.test": { ok: false, error: "invalid_auth" } }, check: all(exits(1), has("stderr", "Slack error on auth.test?: invalid_auth")) },
  { name: "todo set: todo.json names", args: ["todo", "set", T, "doing"], files: { ".config/slack-cli/todo.json": JSON.stringify({ progress: { doing: "running", done: "running" } }) }, fixtures: REACTIONS([R("running")]), check: all(has("stdout", "✓ doing :running: (ts: 1700000000.000100)\n"), notCalled("reactions.add"), notCalled("reactions.remove")) },
];
const FLAG: Case[] = [
  { name: "todo flag: flagged", args: ["todo", "flag", T, "needs-discussion"], fixtures: BASE, check: all(exits(0), has("stdout", `✓ Flagged needs-discussion :thinking_face: (ts: ${HEAD_TS})\n`), bodyOf("reactions.add", '"name":"thinking_face"')) },
  { name: "todo flag: cleared", args: ["todo", "flag", T, "blocked", "--remove"], fixtures: BASE, check: all(has("stdout", "✓ Cleared blocked :lock:"), called("reactions.remove")) },
  { name: "todo flag: already there", args: ["todo", "flag", T, "alert"], fixtures: { ...BASE, "reactions.add": { ok: false, error: "already_reacted" } }, check: all(exits(1), has("stderr", "Error: you've already added that reaction to the message.\n")) },
  { name: "todo flag: no ts", args: ["todo", "flag", "#gtm", "waiting"], fixtures: BASE, check: exits(2) },
  { name: "todo flag: rate limited, retried", args: ["todo", "flag", T, "waiting", "--channel-id", CH], env: { SLACK_RATELIMIT_WAIT_SEC: "0", NODE_ENV: "test" }, fixtures: { ...BASE, "reactions.add": { __sequence: [{ __status: 429, __retryAfter: 1, ok: false }, { ok: true }] } }, check: all(exits(0), has("stderr", "Warning: Slack rate limit hit on reactions.add — backing off for 1s\n")) },
];
const HIST = (m: unknown[], extra: Record<string, unknown> = {}) => msgs(m, extra);
const MULTI = (ts: string, names: string[], text = "a task") => ({ ts, text, reactions: names.map((n) => R(n)) });
const DOCTOR: Case[] = [
  { name: "todo doctor: nothing to fix", args: ["todo", "doctor", "--in", "#gtm"], fixtures: { ...BASE, "conversations.history": HIST([MULTI("1700000001.000100", ["eyes"]), MULTI("1700000002.000100", ["eyes", "white_check_mark"].slice(0, 1)), { ts: "1700000003.000100", reactions: [{ name: "eyes", users: ["U00000002"] }, { name: "lock", users: [ME] }] }]) }, check: all(exits(0), has("stdout", "✓ No multi-state tasks in 3 message(s).\n")) },
  { name: "todo doctor: findings", args: ["todo", "doctor", "--in", "gtm", "--channel-id", CH], fixtures: { ...BASE, "conversations.history": HIST([MULTI("1700000001.000100", ["eyes", "white_check_mark"], `first line ${"x".repeat(70)}\nsecond`), MULTI("1700000002.000100", ["hourglass_flowing_sand", "no_entry_sign", "eyes"], "\u001b[1mbold\u001b[0m"), { text: "no ts" }, MULTI("", ["eyes", "white_check_mark"])]) }, check: all(exits(0), has("stdout", "1700000001.000100  :white_check_mark: :eyes: → keep :white_check_mark:  [needs --fix]  first line xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx\n"), has("stdout", "2 multi-state task(s) in 4 message(s).\n"), notCalled("reactions.add")) },
  { name: "todo doctor: --fix", args: ["todo", "doctor", "--in", "#gtm", "--fix"], fixtures: { ...BASE, "conversations.history": HIST([MULTI("1700000001.000100", ["eyes", "white_check_mark"]), MULTI("1700000002.000100", ["doing", "no_entry_sign", "eyes", "hourglass_flowing_sand"])]), "reactions.add": { __sequence: [{ ok: true }, { ok: false, error: "already_reacted" }] } }, check: all(exits(0), has("stdout", "[fixed]"), called("reactions.remove", 3)) },
  { name: "todo doctor: --fix fails on one", args: ["todo", "doctor", "--in", "#gtm", "--fix"], fixtures: { ...BASE, "conversations.history": HIST([MULTI("1700000001.000100", ["eyes", "white_check_mark"]), MULTI("1700000002.000100", ["no_entry_sign", "eyes"])]), "reactions.remove": { __sequence: [{ ok: false, error: "no_reaction" }, { ok: true }] } }, check: all(has("stdout", "[FAILED: Slack error on reactions.remove: no_reaction]"), has("stdout", "[fixed]")) },
  { name: "todo doctor: the add fails", args: ["todo", "doctor", "--in", "#gtm", "--fix"], fixtures: { ...BASE, "conversations.history": HIST([MULTI("1700000001.000100", ["eyes", "white_check_mark"])]), "reactions.add": { ok: false, error: "missing_scope" } }, check: all(has("stdout", "[FAILED: Slack error on reactions.add: missing_scope]"), notCalled("reactions.remove")) },
  { name: "todo doctor: over pages, truncated", args: ["todo", "doctor", "--in", "#gtm", "--limit", "3"], fixtures: { ...BASE, "conversations.history__channel=C00000001&limit=3": HIST([MULTI("1700000001.000100", ["eyes"]), MULTI("1700000002.000100", ["eyes"])], { response_metadata: { next_cursor: "n2" } }), "conversations.history__channel=C00000001&cursor=n2&limit=1": HIST([MULTI("1700000003.000100", ["eyes", "lock"])], { response_metadata: { next_cursor: "n3" } }) }, check: all(has("stdout", "✓ No multi-state tasks in 3 message(s).\n"), has("stderr", "⚠ Scan limit reached (3 messages) — older history was NOT checked. Raise it with --limit N.\n")) },
  { name: "todo doctor: a fractional limit", args: ["todo", "doctor", "--in", "#gtm", "--limit", "2.5"], fixtures: { ...BASE, "conversations.history__channel=C00000001&limit=2.5": HIST([MULTI("1700000001.000100", ["eyes"]), MULTI("1700000002.000100", ["eyes"])], { response_metadata: { next_cursor: "n2" } }), "conversations.history__channel=C00000001&cursor=n2&limit=0.5": HIST([MULTI("1700000003.000100", ["eyes", "done"])], { response_metadata: { next_cursor: 7 } }) }, check: has("stderr", "⚠ Scan limit reached (2.5 messages)") },
  { name: "todo doctor: an empty page with a cursor", args: ["todo", "doctor", "--in", "#gtm"], fixtures: { ...BASE, "conversations.history": HIST([], { response_metadata: { next_cursor: "again" } }) }, check: all(has("stdout", "in 0 message(s)"), called("conversations.history")) },
  { name: "todo doctor: a zero limit", args: ["todo", "doctor", "--in", "#gtm", "--limit", "0"], fixtures: BASE, check: all(has("stdout", "✓ No multi-state tasks in 0 message(s).\n"), notCalled("conversations.history")) },
  { name: "todo doctor: an unknown channel", args: ["todo", "doctor", "--in", "#nope"], fixtures: BASE, check: all(exits(1), has("stderr", "channel not found: #nope\n")) },
  { name: "todo doctor: history refused", args: ["todo", "doctor", "--in", "#gtm"], fixtures: { ...BASE, "conversations.history": { ok: false, error: "not_in_channel" } }, check: all(exits(1), has("stderr", "Slack error on conversations.history?channel=C00000001&limit=200: not_in_channel\n")) },
  { name: "todo doctor: no --in", args: ["todo", "doctor"], fixtures: BASE, check: exits(1) },
];

// The global middleware's refusals: writes from inside an agent go out as
// a person only on purpose; `todo doctor --fix` is not in the write set.
const AGENT = { AY_AGENT_ID: "agent-1" };
const REFUSALS: Case[] = [
  { name: "refused: pinlog new inside an agent", args: ["pinlog", "new", CH, "s"], env: AGENT, fixtures: BASE, check: all(exits(2), has("stderr", "`pinlog new` would go out as a PERSON"), noRequests) },
  { name: "refused: pinlog set inside an agent", args: ["pinlog", "set", ID, "s", "r"], env: AGENT, fixtures: BASE, check: exits(2) },
  { name: "refused: pinlog pin inside an agent", args: ["pinlog", "pin", ID], env: AGENT, fixtures: BASE, check: exits(2) },
  { name: "refused: todo flag inside an agent", args: ["todo", "flag", T, "alert"], env: AGENT, fixtures: BASE, check: exits(2) },
  { name: "not refused: pinlog new --as-bot inside an agent", args: ["pinlog", "new", CH, "s", "--as-bot"], env: { ...AGENT, SLACK_BOT_TOKEN: BOT }, fixtures: BOT_FX, check: exits(1) },
  { name: "not refused: pinlog get inside an agent", args: ["pinlog", "get", ID], env: AGENT, fixtures: BASE, check: exits(0) },
  { name: "not refused: todo doctor --fix inside an agent", args: ["todo", "doctor", "--in", "#gtm", "--fix"], env: AGENT, fixtures: { ...BASE, "conversations.history": msgs([{ ts: "1700000001.000100", reactions: [R("eyes"), R("done")] }]) }, check: exits(0) },
  { name: "not refused: todo ls inside an agent", args: ["mytodo", "ls"], env: AGENT, fixtures: SEARCH, check: exits(0) },
];

nativeParity("parity: pinlog and todo under the middleware's refusals", REFUSALS.map(quiet));
nativeParity("parity: pinlog new, the gate and its refusals", NEW.map(quiet));
confirmed("parity: pinlog new, confirmed", NEW_DONE.map(quiet));
nativeParity("parity: pinlog set, the gate and its refusals", SET.map(quiet));
confirmed("parity: pinlog set, confirmed", SET_DONE.map(quiet));
nativeParity("parity: pinlog note, the gate", NOTE.map(quiet));
confirmed("parity: pinlog note, confirmed", NOTE_DONE.map(quiet));
nativeParity("parity: pinlog get, ls and pin", [...GET, ...LS, ...PIN].map(quiet));
nativeParity("parity: todo ls and mytodo ls", LIST.map(quiet));
nativeParity("parity: todo set, flag and doctor", [...SET_TODO, ...FLAG, ...DOCTOR].map(quiet));

// What Slack or the disk give in shapes the TypeScript fails on, in bun's
// own words: a log reply without a ts (formatToParts' RangeError, after the
// HEAD), an author whose name is not a string (stripTerminalControls'
// TypeError), a locks directory that cannot be made, a reaction or a
// history message that is null, lists that are not lists.
const NO_TS_LOG = (log: unknown[]): InlineFixtures => ({ ...BASE, "conversations.replies": msgs([{ ts: HEAD_TS, text: HEAD_TEXT }, ...log]) });
const HISTORY_OF = (m: unknown): InlineFixtures => ({ ...BASE, "conversations.history": { ok: true, messages: m } });
nativeParity("parity: pinlog and todo, odd answers", [
  { name: "get: a log entry with no ts", args: ["pinlog", "get", ID], fixtures: NO_TS_LOG([{ text: "no ts" }]), check: all(exits(1), has("stdout", "=== log (1) ===\n"), has("stderr", "date value is not finite in DateTimeFormat formatToParts()")) },
  { name: "get: a log entry, then one with no ts", args: ["pinlog", "get", ID], fixtures: NO_TS_LOG([{ ts: "1700000100.000200", text: "a" }, { text: "no ts" }]), check: all(exits(1), has("stdout", "2023-11-15 07:15 JST  @bot: a\n")) },
  { name: "get: a log entry with no ts, --json", args: ["pinlog", "get", ID, "--json"], fixtures: NO_TS_LOG([{ text: "no ts" }]), check: exits(0) },
  { name: "get: an author whose name is a number", args: ["pinlog", "get", ID], fixtures: { ...NO_TS_LOG([{ ts: "1700000100.000200", user: "U00000004", text: "a" }]), "users.info__user=U00000004": { ok: true, user: { id: "U00000004", real_name: 5 } } }, check: all(exits(1), has("stderr", "s.replace is not a function.")) },
  { name: "get: an author whose display name is a list", args: ["pinlog", "get", ID], fixtures: { ...NO_TS_LOG([{ ts: "1700000100.000200", user: "U00000004", text: "a" }]), "users.info__user=U00000004": { ok: true, user: { id: "U00000004", profile: { display_name: ["x"] } } } }, check: exits(1) },
  { name: "set: the locks directory is a file", args: ["pinlog", "set", ID, "s", "r"], files: { ".config/slack-cli/locks": "x" }, fixtures: BASE, check: all(exits(1), has("stderr", "EEXIST: file already exists, mkdir")) },
  { name: "set: the config directory is a file", args: ["pinlog", "set", ID, "s", "r"], files: { ".config/slack-cli": "x" }, fixtures: BASE, check: all(exits(1), has("stderr", "ENOTDIR: not a directory, mkdir")) },
  { name: "new: a --file under a file", args: ["pinlog", "new", CH, "--file", "board.md/x", "r"], files: { "work/board.md": "x" }, fixtures: NO_BOARDS, skip: { win32: "Windows says ENOENT there, which the binary reads as a missing file" }, check: all(exits(2), has("stderr", "Error: cannot read --file board.md/x: ENOTDIR: not a directory, open 'board.md/x'")) },
  { name: "todo set: a null reaction", args: ["todo", "set", T, "done"], fixtures: REACTIONS([null]), check: all(exits(1), has("stderr", "null is not an object (evaluating 'r.name')")) },
  { name: "todo set: a reaction that is no object", args: ["todo", "set", T, "done"], fixtures: REACTIONS([5]), check: exits(0) },
  { name: "todo doctor: messages that are a text", args: ["todo", "doctor", "--in", "#gtm"], fixtures: HISTORY_OF("xy"), check: has("stdout", "in 2 message(s)") },
  { name: "todo doctor: messages that are a number", args: ["todo", "doctor", "--in", "#gtm"], fixtures: HISTORY_OF(5), check: has("stderr", "number is not iterable") },
  { name: "todo doctor: messages that are an object", args: ["todo", "doctor", "--in", "#gtm"], fixtures: HISTORY_OF({ length: 2 }), check: has("stderr", "{} is not iterable") },
  { name: "todo doctor: a null message", args: ["todo", "doctor", "--in", "#gtm"], fixtures: HISTORY_OF([null]), check: has("stderr", "null is not an object (evaluating 'm.ts')") },
  { name: "todo doctor: a message that is no object", args: ["todo", "doctor", "--in", "#gtm"], fixtures: HISTORY_OF([5]), check: exits(0) },
  { name: "todo doctor: reactions that are a text", args: ["todo", "doctor", "--in", "#gtm"], fixtures: HISTORY_OF([{ ts: "1.000001", reactions: "x" }]), check: has("stderr", "(m.reactions ?? []).filter is not a function.") },
  { name: "todo doctor: a null reaction", args: ["todo", "doctor", "--in", "#gtm"], fixtures: HISTORY_OF([{ ts: "1.000001", reactions: [null] }]), check: has("stderr", "null is not an object (evaluating 'r.users')") },
  { name: "todo doctor: users that are a number", args: ["todo", "doctor", "--in", "#gtm"], fixtures: HISTORY_OF([{ ts: "1.000001", reactions: [{ name: "a", users: 5 }] }]), check: has("stderr", "(r.users ?? []).map is not a function.") },
].map(quiet));

// reactions.get's reactions that are not a list: the TypeScript's TypeError
// quotes its own transpiled source; the binary says it plainly.
native("native: todo set, reactions that are not a list", [
  { name: "todo set: reactions that are not a list", args: ["todo", "set", T, "done"], fixtures: REACTIONS("x"), expect: answers({ stderr: "Error: reactions.get answered with reactions that are not a list\n", exit: 1 }) },
].map((c) => ({ ...c, env: QUIET })));
