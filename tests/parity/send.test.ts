// Parity: `slack send` (rs/src/send.rs) and the write pipeline it is built
// on (rs/src/{gate,quiet,urlguard,escapes,mentions,guards,locales,sentlog,
// attribution}.rs), against ts/cli.ts runSend/cmdSend.
//
// Every case runs the binary with the real package as its root and
// RUSTIFY_HANDBACK_TRACE set: the root is where the locale packs are (the
// choice hint reads them), and a hand-back would print the trace line, so
// an outcome equal to the TypeScript's is the binary's own.
//
// Most cases drop the quiet-hours clock (SLACK_QUIET_TZ=Invalid/Zone) and
// attribution (SLACK_HUB_ATTRIBUTION=off); the ones about them keep them,
// with the runner normalising what changes per run (the clock's minute, the
// pid in the metadata, sent.sqlite as rows).
import { describe, test, expect } from "../harness.ts";
import { spawnSync } from "node:child_process";
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import {
  native, stdinOnWindows, caseTest, ENABLED, HERE, PROFILES_FILE, ROOT, RS_IMPL, SELF, TS_IMPL, USERS, all, dump, exits, handedBack, has, onATerminal, run, same, user,
  type Case, type InlineFixtures, type Outcome, type Route,
} from "./runner.ts";
import { bunGives } from "./write-text.ts";
import { answers, native as nativeCases } from "./runner.ts";

const QUIET = { SLACK_QUIET_TZ: "Invalid/Zone", SLACK_HUB_ATTRIBUTION: "off" };

/** TypeScript and binary on one case; the binary must not hand back. */
function sendParity(title: string, cases: Case[]): void {
  describe.skipIf(!ENABLED)(title, () => {
    for (const c of cases) {
      caseTest(c, 60_000, async () => {
        const tsOut = await run(TS_IMPL, c);
        c.check?.(tsOut);
        expect(tsOut.signal).toBeNull();
        const rsOut = await run(RS_IMPL, c, SELF ? {} : { SLACK_HUB_PACKAGE_ROOT: ROOT, RUSTIFY_HANDBACK_TRACE: "1" });
        dump(c.name, { ts: tsOut, rs: rsOut });
        same(rsOut, tsOut);
      });
    }
  });
}

const q = (c: Case): Case => ({ ...c, env: { ...QUIET, ...c.env } });
const noRequests = (o: Outcome) => expect(o.requests).toEqual([]);
const posted = (o: Outcome) => expect(o.requests.some((r) => r.method === "chat.postMessage")).toBe(true);
const notPosted = (o: Outcome) => expect(o.requests.some((r) => r.method === "chat.postMessage")).toBe(false);
const body = (needle: string) => (o: Outcome) => expect(o.requests.find((r) => r.method === "chat.postMessage")?.body ?? "").toContain(needle);

// ─────────────────────────────── fixtures ───────────────────────────────

const ME = "U00000009";
const SCOPED_AUTH = { ok: true, team_id: "T00000001", user_id: ME, user: "me", team: "Acme", url: "https://acme.slack.com/", __headers: { "x-oauth-scopes": "chat:write,users:read" } };
const CHANNELS = { ok: true, channels: [{ id: "C00000002", name: "random" }, { id: "C00000001", name: "General" }] };
const HISTORY = (msgs: unknown[]) => ({ ok: true, messages: msgs });
const ROSTER = {
  ok: true,
  members: [
    { id: "U00000001", name: "alice", real_name: "Alice Example", profile: { display_name: "Alice", email: "alice@example.com" } },
    { id: "U00000002", name: "bob", real_name: "Bob Example", profile: { display_name: "" } },
    { id: "U00000003", name: "yamada", real_name: "山田 太郎", profile: { display_name: "山田太郎" } },
    { id: "U00000004", name: "suzuki", real_name: "Suzuki", profile: { display_name: "鈴木陽菜" } },
    { id: "U00000005", name: "dup1", real_name: "Sam", profile: { display_name: "sam" } },
    { id: "U00000006", name: "dup2", real_name: "Sam", profile: { display_name: "sam" } },
    { id: "U00000007", name: "gone", deleted: true, profile: { display_name: "Gone" } },
    { id: "USLACKBOT", name: "slackbot", profile: { display_name: "Slackbot" } },
  ],
};
const PERMALINK = (ts: string) => ({ ok: true, permalink: `https://acme.slack.com/archives/C00000001/p${ts.replace(".", "")}` });

/** A channel whose last message is alice's. */
const BASE: InlineFixtures = {
  "auth.test": SCOPED_AUTH,
  "conversations.list": CHANNELS,
  "conversations.history": HISTORY([{ type: "message", user: "U00000001", ts: "1700000500.000100", text: "ship it?\nsecond line" }]),
  "chat.getPermalink": PERMALINK("1700000000.000100"),
  "users.list": ROSTER,
  ...USERS,
};

const THREAD_MSGS = [
  { type: "message", user: "U00000001", ts: "1700000000.000100", text: "Root of the thread with a key sk-abcdefghijklmnopqrstuvwxyz0123456789", reply_count: 3, reply_users: ["U00000002"] },
  { type: "message", username: "deploy-bot", bot_id: "B00000001", ts: "1700000100.000100", text: "deployed build 12" },
  { type: "message", username: "ci", bot_id: "B00000002", ts: "1700000200.000100", text: "all green, ready to merge the change now" },
  { type: "message", username: "ci", bot_id: "B00000002", ts: "1700000300.000100", text: "last \u001b[31mword\u001b[0m" },
];
const THREAD: InlineFixtures = { ...BASE, "conversations.replies": HISTORY(THREAD_MSGS) };

const GATE: Case[] = [
  { name: "gate: a top-level message to #general", args: ["send", "#general", "hello there"], fixtures: BASE, check: all(exits(1), has("stdout", "  → #general (C00000001) — NEW top-level message"), has("stderr", "Rerun with --code="), notPosted) },
  { name: "gate: a wrong code", args: ["send", "#general", "hello", "--code", "zzzz"], fixtures: BASE, check: all(exits(1), has("stderr", "Code mismatch (got zzzz, expected ")) },
  { name: "gate: the channel name, case-insensitively", args: ["send", "#GENERAL", "x"], fixtures: BASE, check: has("stdout", "(C00000001)") },
  { name: "gate: --channel-id, a target that is only a label", args: ["send", "#whatever", "hi", "--channel-id", "C00000001"], fixtures: BASE, check: all(exits(1), has("stdout", "#whatever (C00000001)")) },
  { name: "gate: a raw channel id is named from conversations.info", args: ["send", "C00000001", "hi"], fixtures: { ...BASE, "conversations.info__channel=C00000001": { ok: true, channel: { id: "C00000001", name: "general" } } }, check: has("stdout", "#general (C00000001)") },
  { name: "gate: a channel id the info cannot name", args: ["send", "C00000001", "hi"], fixtures: BASE, check: has("stdout", "  → C00000001 — NEW") },
  { name: "gate: no history, no auth.test", args: ["send", "#general", "hi"], fixtures: { "conversations.list": CHANNELS }, check: all(has("stdout", "  ?: \n"), has("stdout", "(unknown — auth.test failed)")) },
  { name: "gate: the last message by a bot, masked and cut", args: ["send", "#general", "hi"], fixtures: { ...BASE, "conversations.history": HISTORY([{ type: "message", subtype: "bot_message", username: "b", ts: "1.000001", text: "x" }]) } },
  { name: "gate: a channel_join is not the last message shown", args: ["send", "#general", "hi"], fixtures: { ...BASE, "conversations.history": HISTORY([{ type: "message", subtype: "channel_join", user: "U00000002", ts: "1.000001", text: "joined" }]) } },
  { name: "gate: a long last message with a secret", args: ["send", "#general", "hi"], fixtures: { ...BASE, "conversations.history": HISTORY([{ type: "message", username: "x", ts: "1.000001", text: `${"word ".repeat(30)}key 0123456789abcdef0123456789abcdef0123` }]) } },
  { name: "gate: a thread reply previews the thread", args: ["send", "#general:1700000000.000100", "a thread reply"], fixtures: THREAD, check: all(exits(1), has("stdout", "THREAD REPLY"), has("stdout", "--- Recent messages in thread")) },
  // Off a terminal the thread's people stay user ids (no users.info each).
  { name: "gate: a thread of people, off a terminal by id", args: ["send", "#general:1700000000.000100", "x"], fixtures: { ...BASE, "conversations.replies": HISTORY([{ user: "U00000001", ts: "1700000000.000100", text: "root" }, { user: "U00000002", ts: "1700000001.000100", text: "two" }, { user: "U00000003", ts: "1700000002.000100", text: "" }, { user: "U00000005", ts: "1700000003.000100", text: "four" }]) }, check: all(has("stdout", "  2023-11-14 22:13 @U00000003\n"), (o) => expect(o.requests.some((r) => r.method === "users.info")).toBe(false)) },
  { name: "gate: a thread nobody could read", args: ["send", "#general:1700000000.000100", "x"], fixtures: BASE, check: has("stdout", "(thread context unavailable)") },
  { name: "gate: a message permalink is that message's thread", args: ["send", "https://acme.slack.com/archives/C00000001/p1700000100000100?thread_ts=1700000000.000100&cid=C00000001", "x"], fixtures: THREAD, check: has("stdout", "thread of") },
  { name: "gate: an ISO thread ts", args: ["send", "#general:2023-11-14T22:13:20.000100", "x"], fixtures: THREAD, check: has("stdout", "THREAD REPLY") },
  { name: "gate: escapes become line breaks", args: ["send", "#general", "line one\\nline two\\ttab ¥n yen \\\\n kept"], fixtures: BASE, check: has("stdout", "  Message: line one\nline two\ttab \n yen \\n kept\n") },
  { name: "gate: from @me in Acme", args: ["send", "#general", "x"], fixtures: BASE, check: has("stdout", "  From: @me (U00000009) — Acme\n") },
];

// The code the TypeScript asks for, so a case can pass it: run once to read it.
async function codeFor(c: Case): Promise<string> {
  const o = await run(TS_IMPL, q(c));
  const m = /--code=(\w+)/.exec(o.stderr);
  if (!m) throw new Error(`no code for ${c.name}: ${o.stderr}`);
  return m[1]!;
}

/** Cases that pass the code the gate asks for. */
function confirmed(title: string, cases: Case[]): void {
  describe.skipIf(!ENABLED)(title, () => {
    for (const c of cases) {
      caseTest(c, 90_000, async () => {
        const code = await codeFor(c);
        const cc = q({ ...c, args: [...c.args, `--code=${code}`] });
        const tsOut = await run(TS_IMPL, cc);
        c.check?.(tsOut);
        const rsOut = await run(RS_IMPL, cc, SELF ? {} : { SLACK_HUB_PACKAGE_ROOT: ROOT, RUSTIFY_HANDBACK_TRACE: "1" });
        dump(c.name, { ts: tsOut, rs: rsOut });
        same(rsOut, tsOut);
      });
    }
  });
}

const SENT: Case[] = [
  { name: "sent: a top-level message", args: ["send", "#general", "hello"], fixtures: BASE, check: all(exits(0), posted, has("stdout", "✓ Sent: https://acme.slack.com/archives/C00000001/p1700000000000100\n")) },
  { name: "sent: --json", args: ["send", "#general", "hello", "--json"], fixtures: BASE, check: has("stdout", '{"ok":true,"channel":"C00000001","ts":"1700000000.000100","permalink":') },
  { name: "sent: --json in a thread, no permalink", args: ["send", "#general:1700000000.000100", "hello", "--json"], fixtures: { ...THREAD, "chat.getPermalink": { ok: false, error: "nope" } }, check: has("stdout", '{"ok":true,"channel":"C00000001","ts":"1700000000.000100","thread_ts":"1700000000.000100"}\n') },
  { name: "sent: --json twice is --json", args: ["send", "#general", "hello", "--json", "--json"], fixtures: BASE, check: has("stdout", '{"ok":true,') },
  { name: "sent: camelCase options", args: ["send", "#whatever", "see:https://x.example", "--channelId", "C00000001", "--allowUrlAdjacent", "--anyThread"], fixtures: BASE, check: all(posted, has("stderr", "⚠ Warning: Ambiguous URL boundary")) },
  { name: "sent: no permalink", args: ["send", "#general", "hello"], fixtures: { ...BASE, "chat.getPermalink": { ok: false, error: "nope" } }, check: has("stdout", "✓ Sent (ts: 1700000000.000100)\n") },
  { name: "sent: a thread reply with --broadcast", args: ["send", "#general:1700000000.000100", "hello", "--broadcast"], fixtures: THREAD, check: body('"thread_ts":"1700000000.000100","reply_broadcast":true') },
  { name: "sent: --broadcast at top level is not sent", args: ["send", "#general", "hello", "--broadcast"], fixtures: BASE, check: body('"blocks":[{"type":"markdown","text":"hello"}]}') },
  { name: "sent: every kind of character in the body", args: ["send", "#general", "q\" b\\\\ ctl\u0001\u001f del\u007f ls\u2028 😀 </script> é\\t"], fixtures: BASE, check: body('ctl\\u0001\\u001f') },
  { name: "sent: Slack refuses the post", args: ["send", "#general", "hello"], fixtures: { ...BASE, "chat.postMessage": { ok: false, error: "not_in_channel" } }, check: all(exits(1), has("stderr", "Slack error on chat.postMessage: not_in_channel")) },
  { name: "sent: Slack refuses the post, friendly", args: ["send", "#general", "hello"], fixtures: { ...BASE, "chat.postMessage": { ok: false, error: "missing_scope" } }, check: has("stderr", "lacks the chat:write scope") },
  { name: "sent: the answer is not JSON", args: ["send", "#general", "hello"], fixtures: { ...BASE, "chat.postMessage": { __raw: "<html>oops</html>", __status: 502 } }, check: has("stderr", "Slack error on chat.postMessage: the answer (HTTP 502) is not JSON") },
];

// ─────────────────────────── text: escapes, URLs, mentions ───────────────────────────

const TEXT: Case[] = [
  // A refused URL throws while the context read cmdSend started beside
  // auth.test may still be on its way (racyTail).
  { name: "url guard: glued before refuses", args: ["send", "#general", "see:https://x.example/a"], fixtures: BASE, racyTail: true, check: all(exits(1), has("stderr", "Ambiguous URL boundary"), notPosted) },
  { name: "url guard: non-ASCII after refuses", args: ["send", "#general", "見て https://x.example/内容"], fixtures: BASE, racyTail: true, check: all(exits(1), has("stderr", "runs into \"内\" after it")) },
  { name: "url guard: --allow-url-adjacent warns", args: ["send", "#general", "see:https://x.example/a", "--allow-url-adjacent"], fixtures: BASE, check: all(exits(1), has("stderr", "⚠ Warning: Ambiguous URL boundary")) },
  { name: "url guard: trailing punctuation only warns", args: ["send", "#general", "see https://x.example/a."], fixtures: BASE, check: has("stderr", "⚠ URL ends in punctuation") },
  { name: "url guard: --fix-urls wraps them", args: ["send", "#general", "see:https://x.example/内容.", "--fix-urls"], fixtures: BASE, check: has("stdout", "Message: see:<https://x.example/>内容.") },
  { name: "url guard: in code it is fine", args: ["send", "#general", "`a:https://x.example` and <https://y.example|y>:z"], fixtures: BASE, check: exits(1) },
  { name: "url guard: after an escape", args: ["send", "#general", "a\\nb:https://x.example"], fixtures: BASE, racyTail: true, check: has("stderr", "glued to") },
  { name: "mentions: @alice resolves", args: ["send", "#general", "hi @alice and @Bob."], fixtures: BASE, check: all(has("stdout", "--- Mentions"), has("stdout", "  ✓ @alice → @Alice (U00000001) — will notify"), has("stdout", "Message: hi <@U00000001> and <@U00000002>.")) },
  { name: "mentions: @here is looked up like a name", args: ["send", "#general", "@here deploy is done"], fixtures: { ...BASE, "conversations.members": { ok: true, members: [] } }, check: has("stderr", "@here matched no one") },
  { name: "mentions: by email", args: ["send", "#general", "cc @alice@example.com"], fixtures: BASE },
  { name: "mentions: no one, and ambiguous", args: ["send", "#general", "@nobody @sam"], fixtures: { ...BASE, "conversations.members": { ok: true, members: ["U00000001"] } }, check: all(has("stderr", "⚠ @nobody matched no one"), has("stderr", "⚠ @sam matches multiple people")) },
  { name: "mentions: a Slack Connect guest from the channel's members", args: ["send", "#general", "hi @guest"], fixtures: { ...BASE, "conversations.members": { ok: true, members: ["U00000001", "U00000088"] }, "users.info__user=U00000088": user("U00000088", "guest", { profile: { display_name: "Guest" } }) }, check: has("stdout", "<@U00000088>") },
  { name: "mentions: members unreadable → unavailable", args: ["send", "#general", "@nobody @nope"], fixtures: BASE, check: has("stderr", "could not fetch the user list") },
  { name: "mentions: users.list unreadable", args: ["send", "#general", "@alice"], fixtures: { ...BASE, "users.list": { ok: false, error: "missing_scope" }, "conversations.members": { ok: true, members: ["U00000001"] } }, check: has("stdout", "<@U00000001>") },
  { name: "mentions: a CJK name with an honorific", args: ["send", "#general", "@山田太郎さん お願いします @鈴木陽菜"], fixtures: BASE, check: has("stdout", "<@U00000003>さん") },
  { name: "mentions: --no-mentions", args: ["send", "#general", "hi @alice", "--no-mentions"], fixtures: BASE, check: has("stdout", "Message: hi @alice\n") },
  { name: "mentions: users.list in pages", args: ["send", "#general", "@zed"], fixtures: { ...BASE, "users.list": { __sequence: [{ ok: true, members: [], response_metadata: { next_cursor: "p2" } }, { ok: true, members: [{ id: "U00000077", name: "zed" }] }] } }, check: has("stdout", "<@U00000077>") },
  { name: "lint: a name with an honorific, untagged", args: ["send", "#general", "山田さん、確認お願いします"], fixtures: BASE, check: has("stderr", "⚠ possible untagged mention: 山田さん — @山田太郎 won't be notified (did you mean <@U00000003>?)") },
  { name: "lint: a greeting and a salutation", args: ["send", "#general", "Hi alice\nBob, see this"], fixtures: BASE, check: has("stderr", "possible untagged mention: alice") },
  { name: "lint: not for the DM's other member", args: ["send", "D00000001", "hi alice"], fixtures: { ...BASE, "conversations.info__channel=D00000001": { ok: true, channel: { id: "D00000001", is_im: true, user: "U00000001" } } } },
  { name: "lint: not for a thread's participants", args: ["send", "#general:1700000000.000100", "hi bob"], fixtures: THREAD },
  { name: "lint: without mentions, with the bot's token", args: ["send", "#general", "Hi alice", "--no-mentions", "--as-bot"], env: { SLACK_BOT_TOKEN: "xoxb-bot" }, fixtures: BASE, check: (o) => expect(o.requests.find((r) => r.method === "users.list")?.auth).toBe("Bearer xoxb-bot") },
  { name: "lint: a tagged name is not linted", args: ["send", "#general", "hi bob <@U00000002>"], fixtures: BASE },
];

// ─────────────────────────── warnings: hint, self-DM, unreplied, duplicate ───────────────────────────

const MINE_LAST = HISTORY([{ type: "message", user: ME, ts: "1700000400.000100", text: "my last one" }]);
const WARN: Case[] = [
  { name: "hint: a choice asked in prose", args: ["send", "#general", "Ship it today? (yes/no)"], fixtures: BASE, check: has("stderr", "hint: this looks like a choice question — use  slack ask '#general'") },
  { name: "hint: (a) … (b) …?", args: ["send", "#general", "Pick one: (a) red (b) blue?"], fixtures: BASE, check: has("stderr", "hint:") },
  { name: "hint: in Japanese", args: ["send", "#general", "どちらにしますか？"], fixtures: BASE, check: has("stderr", "hint:") },
  { name: "hint: not in code", args: ["send", "#general", "`(yes/no)`"], fixtures: BASE },
  { name: "hint: not with --code", args: ["send", "#general", "Ship it? (y/n)", "--code", "0000"], fixtures: BASE, check: all(has("stderr", "Code mismatch")) },
  { name: "hint: a pack override adds a pattern", args: ["send", "#general", "flip a coin"], files: { "work/.slack-hub/locales/en.json": '{"lang":"en","choice_patterns":["flip"]}' }, fixtures: BASE, check: has("stderr", "hint:") },
  { name: "hint: patterns that are a string are its characters", args: ["send", "#general", "a quiz"], files: { "work/.slack-hub/locales/en.json": '{"lang":"en","choice_patterns":"zq"}' }, fixtures: BASE },
  { name: "hint: a pattern that is not a string is its String()", args: ["send", "#general", "x 5 y"], files: { "work/.slack-hub/locales/en.json": '{"lang":"en","choice_patterns":[5, null]}' }, fixtures: BASE, check: has("stderr", "hint:") },
  { name: "hint: a broken override pattern is skipped", args: ["send", "#general", "flip a coin"], files: { "work/.slack-hub/locales/xx.json": '{"lang":"xx","choice_patterns":["(", "coin$"]}' }, fixtures: BASE, check: has("stderr", "hint:") },
  { name: "self-DM: @me", args: ["send", "@me", "note to self"], fixtures: { ...BASE, "conversations.list__limit=200&types=im": { ok: true, channels: [{ id: "D00000009", user: ME }] }, "conversations.info__channel=D00000009": { ok: true, channel: { id: "D00000009", is_im: true, user: ME } } }, check: has("stderr", "Warning: \"@me\" is a DM to yourself") },
  { name: "self-DM: by channel id", args: ["send", "#x", "note", "--channel-id", "D00000009"], fixtures: { ...BASE, "conversations.info__channel=D00000009": { ok: true, channel: { id: "D00000009", is_im: true, user: ME } } }, check: has("stderr", "DM to yourself") },
  { name: "unreplied: the last message is mine", args: ["send", "#general", "again"], fixtures: { ...BASE, "conversations.history": MINE_LAST, "chat.getPermalink__channel=C00000001&message_ts=1700000400.000100": PERMALINK("1700000400.000100") }, check: has("stderr", '    slack edit "https://acme.slack.com/archives/C00000001/p1700000400000100" "<new text>"') },
  { name: "unreplied: no permalink, the --channel-id form", args: ["send", "#general", "again"], fixtures: { ...BASE, "conversations.history": MINE_LAST, "chat.getPermalink": { ok: false, error: "x" } }, check: has("stderr", '--channel-id C00000001') },
  { name: "unreplied: SLACK_UNREPLIED_WARN=0", args: ["send", "#general", "again"], env: { SLACK_UNREPLIED_WARN: "0" }, fixtures: { ...BASE, "conversations.history": MINE_LAST } },
  { name: "unreplied: the bot's own last message", args: ["send", "#general", "again"], fixtures: { ...BASE, "auth.test": { ...SCOPED_AUTH, bot_id: "B00000001" }, "conversations.history": HISTORY([{ type: "message", subtype: "bot_message", bot_id: "B00000001", ts: "1700000400.000100", text: "bot said" }]) }, check: has("stderr", "They haven't replied yet") },
  { name: "duplicate: near-identical in the thread", args: ["send", "#general:1700000000.000100", "All green, ready to merge the change now!"], fixtures: THREAD, check: has("stderr", "⚠ possible duplicate: 100% similar to an existing thread message — 2023-11-14 22:16 @ci: all green") },
  { name: "duplicate: close", args: ["send", "#general:1700000000.000100", "all green, ready to merge this change now"], fixtures: THREAD, check: has("stderr", "possible duplicate") },
];

// ─────────────────────────── stdin, empty messages ───────────────────────────

const INPUT: Case[] = [
  { name: "stdin: the message from a pipe", args: ["send", "#general", "-"], stdin: "from stdin\nsecond\n\n", fixtures: BASE, check: has("stdout", "Message: from stdin\nsecond\n") },
  { name: "stdin: escapes in it too", args: ["send", "#general", "-"], stdin: "a\\nb", fixtures: BASE, check: has("stdout", "Message: a\nb\n") },
  { name: "stdin: a BOM and bad bytes", args: ["send", "#general", "-", "--no-mentions"], stdin: "\ufeffhi \udc80 there  \t\n", fixtures: BASE },
  { name: "stdin: empty", args: ["send", "#general", "-"], fixtures: BASE, check: all(exits(1), has("stderr", "Error: message is empty"), noRequests) },
  { name: "stdin: only whitespace", args: ["send", "#general", "-"], stdin: " \n\t \u3000\n", fixtures: BASE, check: has("stderr", "message is empty") },
  { name: "stdin: `-` before the options", args: ["send", "#general", "-", "--json"], stdin: "x", fixtures: BASE, check: exits(1) },
  { name: "empty: an empty message", args: ["send", "#general", ""], fixtures: BASE, check: all(has("stderr", "Error: message is empty"), noRequests) },
  { name: "empty: only spaces", args: ["send", "#general", " \u00a0 "], fixtures: BASE, check: has("stderr", "message is empty") },
];

// ─────────────────────────── destinations: --user-id, @user, --to ───────────────────────────

const DM_OPEN: InlineFixtures = { ...BASE, "conversations.open": { ok: true, channel: { id: "D00000001" } }, "conversations.info__channel=D00000001": { ok: true, channel: { id: "D00000001", is_im: true, user: "U00000001" } } };
const DEST: Case[] = [
  { name: "dest: --user-id opens the DM", args: ["send", "@alice", "hi", "--user-id", "U00000001"], fixtures: DM_OPEN, check: all(has("stdout", "@alice (D00000001)"), (o) => expect(o.requests.filter((r) => r.method === "conversations.open")[0]?.body).toBe('{"users":"U00000001"}')) },
  { name: "dest: conversations.open answers with something that is not JSON", args: ["send", "@alice", "hi", "--user-id", "U00000001"], fixtures: { ...DM_OPEN, "conversations.open": { __raw: "<html>" } }, check: all(exits(1), has("stderr", "Slack error on conversations.open: the answer (HTTP 200) is not JSON")) },
  { name: "dest: conversations.open refused", args: ["send", "@alice", "hi", "--user-id", "U00000001"], fixtures: { ...DM_OPEN, "conversations.open": { ok: false, error: "user_not_found" } }, check: has("stderr", "Slack error on conversations.open: user_not_found") },
  { name: "dest: @alice, an existing DM", args: ["send", "@alice", "hi"], fixtures: { ...DM_OPEN, "conversations.list__limit=200&types=im": { ok: true, channels: [{ id: "D00000001", user: "U00000001" }] } }, check: has("stdout", "  → @alice (D00000001)") },
  { name: "dest: @alice, no DM", args: ["send", "@alice", "hi"], fixtures: { ...BASE, "conversations.list__limit=200&types=im": { ok: true, channels: [] } }, check: all(exits(1), has("stderr", "No existing DM with @alice (U00000001). Open it once in Slack first.")) },
  { name: "dest: @nobody", args: ["send", "@nobody", "hi"], fixtures: { ...BASE, "conversations.list__limit=200&types=im": { ok: true, channels: [] } }, check: has("stderr", "User not found: @nobody") },
  { name: "dest: #nope", args: ["send", "#nope", "hi"], fixtures: BASE, check: all(exits(1), has("stderr", "channel not found: #nope")) },
  { name: "dest: a bare name is not a target", args: ["send", "general", "hi"], fixtures: BASE, check: has("stderr", "Target must start with # or @") },
  { name: "dest: a bad ISO ts", args: ["send", "#general:2026-01-01Tx", "hi"], fixtures: BASE, check: has("stderr", "Invalid message timestamp") },
  { name: "dest: an alias from .slack-hub", args: ["send", "deploys", "hi"], files: { "work/.slack-hub/settings.yml": "subscriptions:\n  deploys:\n    channel: C00000001\n    thread_ts: \"1700000000.000100\"\n" }, fixtures: THREAD, check: has("stdout", "THREAD REPLY") },
  { name: "dest: a settings file that cannot be read", args: ["send", "deploys", "hi"], files: { "work/.slack-hub/settings.yml/": "" }, fixtures: BASE, check: exits(1) },
  { name: "dest: a recipient's zone for the clock", args: ["send", "D00000001", "hi"], env: { SLACK_QUIET_TZ: null, SLACK_QUIET_START: "0", SLACK_QUIET_END: "24" }, fixtures: { ...DM_OPEN, "users.info__user=U00000001": user("U00000001", "alice", { tz: "America/New_York", profile: { display_name: "Alice" } }) }, check: all(has("stdout", "(America/New_York, recipient)"), has("stdout", "⚠ QUIET HOURS (0:00-24:00) — this will buzz a phone. Send only")) },
  { name: "dest: a recipient with no zone, cached as such", args: ["send", "D00000001", "hi"], env: { SLACK_QUIET_TZ: "UTC", SLACK_QUIET_START: "5", SLACK_QUIET_END: "5" }, fixtures: DM_OPEN, check: all(has("stdout", "(UTC, sender — recipient's timezone unknown)"), (o) => expect(o.files[".config/slack-cli/cache.json"]).toContain('"T00000001\\ttz:U00000001": {\n      "value": "?"')) },
  { name: "dest: a bot recipient's zone is unknown", args: ["send", "D00000001", "hi"], env: { SLACK_QUIET_TZ: "+09:00" }, fixtures: { ...DM_OPEN, "users.info__user=U00000001": user("U00000001", "bot", { is_bot: true, tz: "America/Los_Angeles" }) }, check: has("stdout", "(+09:00, sender") },
  { name: "dest: the zone from the cache", args: ["send", "D00000001", "hi"], env: { SLACK_QUIET_TZ: null }, files: { ".config/slack-cli/cache.json": JSON.stringify({ channels: {}, users: { "T00000001\ttz:U00000001": { value: "Europe/Paris", expires: 4102444800000 } } }) }, fixtures: DM_OPEN, check: has("stdout", "(Europe/Paris, recipient)") },
];

const TO = "https://acme.slack.com/archives/C00000001/p1700000100000100";
const TO_CASES: Case[] = [
  { name: "--to: the answered message is in another thread", args: ["send", "#general", "hi", "--to", TO], fixtures: { ...THREAD, "conversations.replies": HISTORY([{ ts: "1700000100.000100", thread_ts: "1700000000.000100" }]) }, check: all(exits(2), has("stderr", "Error: the message you are answering (1700000100.000100) is in C00000001 thread 1700000000.000100, but the destination is C00000001 (top level).")) },
  { name: "--to: the same thread goes on", args: ["send", "#general:1700000000.000100", "hi", "--to", TO], fixtures: { ...THREAD, "conversations.replies": HISTORY([{ ts: "1700000100.000100", thread_ts: "1700000000.000100" }]) }, check: exits(1) },
  { name: "--to: a top-level message nobody answered", args: ["send", "#general:1700000100.000100", "hi", "--to", TO], fixtures: { ...BASE, "conversations.replies": { ok: false, error: "thread_not_found" } }, check: exits(1) },
  { name: "--to: --any-thread skips it", args: ["send", "#general", "hi", "--to", TO, "--any-thread"], fixtures: BASE, check: exits(1) },
  { name: "--to: not a message", args: ["send", "#general", "hi", "--to", "#general"], fixtures: BASE, check: all(exits(1), has("stderr", '--to needs a message permalink (or #chan:<ts>), got "#general"')) },
  { name: "--to: a permalink target is read too", args: ["send", TO, "hi", "--to", "#general:1700000100.000100"], fixtures: { ...THREAD, "conversations.replies": HISTORY([{ ts: "1700000100.000100", thread_ts: "1700000000.000100" }]) }, check: exits(1) },
  { name: "--to: before the empty message", args: ["send", "#general", "", "--to", "#nope:1700000100.000100"], fixtures: BASE, check: all(exits(1), has("stderr", "channel not found: #nope")) },
];

// ─────────────────────────── --as-bot ───────────────────────────

const BOT = "xoxb-bot";
const BOT_FX: InlineFixtures = {
  ...BASE,
  "auth.test": { __byAuth: { [`Bearer ${BOT}`]: { ok: true, user_id: "U000000B0", user: "deploy-bot", bot_id: "B000000B0", team: "Acme", __headers: { "x-oauth-scopes": "chat:write, im:write,im:history,im:read" } }, "*": SCOPED_AUTH } },
  "conversations.list__limit=200&types=im": { ok: true, channels: [] },
  "conversations.open": { ok: true, channel: { id: "D000000B1" } },
  "bots.info": { ok: true, bot: { app_id: "A00000001", user_id: "U000000B0" } },
};
const AS_BOT: Case[] = [
  { name: "as-bot: no bot token", args: ["send", "#general", "hi", "--as-bot"], fixtures: BASE, check: all(exits(1), has("stderr", "Error: --as-bot needs a bot token, but no xoxb- token was found."), noRequests) },
  { name: "as-bot: @alice with the user token, the DM with the bot's", args: ["send", "@alice", "hi", "--as-bot"], env: { SLACK_BOT_TOKEN: BOT }, fixtures: BOT_FX, check: all(has("stdout", " [as bot]"), (o) => expect(o.requests.find((r) => r.method === "conversations.open")?.auth).toBe(`Bearer ${BOT}`)) },
  { name: "as-bot: @nobody cannot be resolved", args: ["send", "@nobody", "hi", "--as-bot"], env: { SLACK_BOT_TOKEN: BOT }, fixtures: BOT_FX, check: all(exits(1), has("stderr", "Error: could not resolve @nobody to a user for the bot DM.\n  User not found: @nobody"), has("stderr", "Tip: pass --user-id <Uxxxx> to skip the lookup.")) },
  { name: "as-bot: a channel", args: ["send", "#general", "hi", "--as-bot"], env: { SLACK_BOT_TOKEN: BOT }, fixtures: BOT_FX, check: has("stdout", "@deploy-bot (U000000B0) — Acme [as bot]") },
  { name: "as-bot: a DM to yourself is not warned about", args: ["send", "#x", "hi", "--as-bot", "--channel-id", "D00000009"], env: { SLACK_BOT_TOKEN: BOT }, fixtures: { ...BOT_FX, "conversations.info__channel=D00000009": { ok: true, channel: { id: "D00000009", is_im: true, user: ME } } } },
  { name: "as-bot: @bot identity turns it on", args: ["@ops", "send", "#general", "hi"], env: { OPS: BOT }, files: { ".config/slack-hub/settings.yml": "identities:\n  ops: {kind: bot, env: OPS}\n" }, fixtures: BOT_FX, check: has("stdout", "[as bot]") },
];
const AS_BOT_SENT: Case[] = [
  { name: "as-bot sent: a bot DM, with the messaging note", args: ["send", "@alice", "hi", "--as-bot"], env: { SLACK_BOT_TOKEN: BOT }, fixtures: BOT_FX, check: all(posted, has("stderr", "Note: if @alice can't reply (app messaging may be off), enable Messages Tab: https://api.slack.com/apps/A00000001 → App Home.")) },
  { name: "as-bot sent: a bot without the reply scopes", args: ["send", "@alice", "hi", "--as-bot"], env: { SLACK_BOT_TOKEN: BOT }, fixtures: { ...BOT_FX, "auth.test": { __byAuth: { [`Bearer ${BOT}`]: { ok: true, user_id: "U000000B0", user: "deploy-bot", team: "Acme", __headers: { "x-oauth-scopes": "chat:write" } }, "*": SCOPED_AUTH } } }, check: has("stderr", "⚠ This bot CANNOT send DMs — missing scope(s): im:write.") },
  { name: "as-bot sent: a bot that cannot read the replies", args: ["send", "@alice", "hi", "--as-bot"], env: { SLACK_BOT_TOKEN: BOT }, fixtures: { ...BOT_FX, "bots.info": { ok: false, error: "bot_not_found" }, "auth.test": { __byAuth: { [`Bearer ${BOT}`]: { ok: true, user_id: "U000000B0", user: "deploy-bot", bot_id: "B000000B0", team: "Acme", __headers: { "x-oauth-scopes": "chat:write,im:write" } }, "*": SCOPED_AUTH } } }, check: has("stderr", "⚠ This bot can send DMs, but the user's replies will NOT be readable.\n  Make escalation DMs two-way:\n  1. https://api.slack.com/apps → App Home") },
  { name: "as-bot sent: --user-id skips the lookup", args: ["send", "@alice", "hi", "--as-bot", "--user-id", "U00000001"], env: { SLACK_BOT_TOKEN: BOT }, fixtures: BOT_FX, check: posted },
];

// ─────────────────────────── attribution, the sent log, the metadata ───────────────────────────

const WHO = { SLACK_HUB_ATTRIBUTION: null, SLACK_HUB_AGENT_CLI: "test-cli", SLACK_HUB_AGENT_PID: "4242", SLACK_HUB_AGENT_SESSION: "sess-1", SLACK_HUB_IDENTITY: "me" };
const LOGGED: Case[] = [
  { name: "log: metadata and a sent.sqlite row", args: ["send", "#general", "hello"], env: WHO, fixtures: BASE, check: all(body('"metadata":{"event_type":"slack_hub_sent","event_payload":{"kind":"send","pid":"<pid>"'), (o) => expect(o.files[".config/slack-cli/sent.sqlite"]).toContain('"identity": "me"')) },
  { name: "log: a thread reply, as the bot", args: ["send", "#general:1700000000.000100", "hello", "--as-bot"], env: { ...WHO, SLACK_BOT_TOKEN: BOT }, fixtures: { ...BOT_FX, "conversations.replies": HISTORY(THREAD_MSGS) }, check: (o) => expect(o.files[".config/slack-cli/sent.sqlite"]).toContain('"as_bot": 1') },
  { name: "log: AI_AGENT names the CLI", args: ["send", "#general", "hello"], env: { SLACK_HUB_ATTRIBUTION: null, AI_AGENT: "claude-code_2.0_agent", CLAUDE_PID: "77", CLAUDE_CODE_SESSION_ID: "s2" }, fixtures: BASE, check: body('"agent_pid":77,"cli":"claude-code","session_id":"s2"') },
  { name: "log: SLACK_HUB_SENT_DB", args: ["send", "#general", "hello"], env: { ...WHO, SLACK_HUB_SENT_DB: "{home}/logs/sent.db" }, fixtures: BASE, check: (o) => expect(Object.keys(o.files)).toContain("logs/sent.db") },
  { name: "log: a log that cannot be opened", args: ["send", "#general", "hello"], env: { ...WHO, SLACK_HUB_SENT_DB: "{home}/a-dir" }, files: { "a-dir/": "" }, fixtures: BASE, check: all(exits(0), has("stderr", "  (could not record to the sent log: cannot open the sent log: this runtime has no SQLite")) },
  { name: "log: rows add up", args: ["send", "#general", "hello"], env: WHO, fixtures: BASE },
  { name: "log: Slack refuses the metadata, sent without it", args: ["send", "#general", "hello"], env: WHO, fixtures: { ...BASE, "chat.postMessage": { __whenBodyIncludes: { needle: "metadata", response: { ok: false, error: "invalid_metadata_schema" } } } }, check: (o) => expect(o.requests.filter((r) => r.method === "chat.postMessage").length).toBe(2) },
  { name: "log: the agent found up the process tree", args: ["send", "#general", "hello"], env: { SLACK_HUB_ATTRIBUTION: null }, fixtures: BASE, check: body('"event_payload":{"kind":"send","pid":"<pid>"') },
  { name: "log: SLACK_HUB_ATTRIBUTION=no", args: ["send", "#general", "hello"], env: { ...WHO, SLACK_HUB_ATTRIBUTION: "No" }, fixtures: BASE, check: (o) => expect(Object.keys(o.files).some((f) => f.endsWith("sent.sqlite"))).toBe(false) },
];

// ─────────────────────────── the clock ───────────────────────────

const CLOCK: Case[] = [
  { name: "clock: the sender's zone, quiet", args: ["send", "#general", "hi"], env: { SLACK_HUB_ATTRIBUTION: "off", SLACK_QUIET_START: "0", SLACK_QUIET_END: "24" }, fixtures: BASE, check: has("stdout", "🕐 <now> (Asia/Tokyo, sender — recipient's timezone unknown)\n⚠ QUIET HOURS (0:00-24:00) — this will buzz a phone. Their local time may differ.") },
  { name: "clock: never quiet", args: ["send", "#general", "hi"], env: { SLACK_HUB_ATTRIBUTION: "off", SLACK_QUIET_START: "3", SLACK_QUIET_END: "3" }, fixtures: BASE, check: has("stdout", "🕐 <now> (Asia/Tokyo, sender") },
  { name: "clock: a zone in lower case", args: ["send", "#general", "hi"], env: { SLACK_HUB_ATTRIBUTION: "off", SLACK_QUIET_TZ: "europe/london", SLACK_QUIET_START: "x" }, fixtures: BASE, check: has("stdout", "(europe/london, sender") },
];

// ─────────────────────────── the middleware, for a write ───────────────────────────

const TWO_IDS = { ".config/slack-hub/settings.yml": "identities:\n  alice: {kind: user, env: ALICE}\n  deploy-bot: {kind: bot, env: OPS}\n" };
const REFUSED: Case[] = [
  { name: "refused: SLACK_BOT_TOKEN exported", args: ["send", "#general", "hi"], env: { SLACK_TOKEN: null, SLACK_BOT_TOKEN: "xoxb-exported" }, files: { ...PROFILES_FILE, ".slack-cli/workspace": "other" }, check: all(exits(2), has("stderr", "SLACK_BOT_TOKEN is exported in the environment"), noRequests) },
  { name: "refused: a project's SLACK_BOT_TOKEN", args: ["send", "#general", "hi"], env: { SLACK_TOKEN: null }, files: { ...PROFILES_FILE, ".slack-cli/workspace": "other", "work/.slack-cli/.env.local": "SLACK_BOT_TOKEN=xoxb-project\n" }, check: has("stderr", "set in <tmp>/home/work/.slack-cli/.env.local") },
  { name: "refused: inside an agent", args: ["send", "#general", "hi"], env: { CLAUDECODE: "1" }, files: TWO_IDS, check: all(exits(2), has("stderr", "from inside an agent (CLAUDECODE is set)")) },
  { name: "refused: --as-user inside an agent", args: ["send", "#general", "hi", "--as-user"], env: { AGENT_YES_PID: "1" }, check: has("stderr", "--as-user is not accepted from an agent") },
  { name: "refused: several identities, none named", args: ["send", "#general", "hi"], files: TWO_IDS, check: has("stderr", "several identities are configured (@alice | @deploy-bot)") },
  { name: "refused: @user with --as-bot", args: ["@alice", "send", "#general", "hi", "--as-bot"], env: { ALICE: "xoxp-alice" }, files: TWO_IDS, check: has("stderr", "Error: @alice is a user identity, but --as-bot was given") },
  { name: "refused: no token", args: ["send", "#general", "hi"], env: { SLACK_TOKEN: null }, check: all(exits(1), has("stderr", "No Slack token found")) },
  { name: "allowed: several identities, --as-user", args: ["send", "#general", "hi", "--as-user"], files: TWO_IDS, fixtures: BASE, check: exits(1) },
  { name: "allowed: inside an agent as @alice", args: ["@alice", "send", "#general", "hi"], env: { CLAUDECODE: "1", ALICE: "xoxp-alice" }, files: TWO_IDS, fixtures: BASE, check: (o) => expect(o.requests[0]?.auth).toBe("Bearer xoxp-alice") },
  { name: "allowed: -w picks the profile", args: ["send", "#general", "hi", "-w", "other"], files: PROFILES_FILE, fixtures: BASE, check: (o) => expect(o.requests[0]?.auth).toBe("Bearer xoxp-other") },
  { name: "allowed: an xoxc profile sends its cookie", args: ["send", "#general", "hi", "--workspace=acme-alice"], files: PROFILES_FILE, fixtures: BASE, check: (o) => expect(o.requests[0]?.cookie).toBe("d=xoxd-shared") },
];

sendParity("parity: send's confirm gate", GATE.map(q));
sendParity("parity: send's text (escapes, URLs, mentions, the lint)", TEXT.map(q));
sendParity("parity: send's warnings", WARN.map(q));
sendParity("parity: send's stdin and empty messages", INPUT.map((c) => q(c.name.startsWith("stdin:") ? stdinOnWindows(c) : c)));
// The binary reads stdin on every system, Windows too, where the JavaScript
// ends at Bun.stdin.text() (STDIN_TEXT_ON_WINDOWS).
native("native: send reads stdin, on every system", INPUT.filter((c) => c.name === "stdin: the message from a pipe" || c.name === "stdin: empty").map((c) => ({
  ...q(c), expect: (o: Outcome) => c.check?.(o),
})));
sendParity("parity: send's destinations", DEST.map(q));
sendParity("parity: send --to", TO_CASES.map(q));
sendParity("parity: send --as-bot", AS_BOT.map(q));
sendParity("parity: send's clock", CLOCK);
sendParity("parity: the middleware's refusals of a write", REFUSED.map(q));
confirmed("parity: send, confirmed", SENT);
confirmed("parity: send --as-bot, confirmed", AS_BOT_SENT);
confirmed("parity: send with attribution and the sent log", LOGGED);

// ─────────────────────────────── hand-backs ───────────────────────────────

// Every shape yargs takes, read by rs/src/yargs.rs: usage errors and help are
// yargs' own (answered before the handler), the rest reaches the handler as
// the TypeScript's argv.
const SHAPES: Case[] = [
  ...[
    ["send"], ["send", "#general"], ["send", "#general", "a", "b"], ["send", "--help"], ["send", "#general", "x", "-h"], ["send", "-", "x"],
    ["send", "#general", "-", "-"], ["send", "#general", "x", "--code"], ["send", "#general", "x", "--code", "-"], ["send", "#general", "x", "--code="],
    ["send", "#general", "x", "--mentions", "--no-mentions"], ["send", "#general", "@alice", "--no-mentions", "--mentions"], ["send", "#general", "x", "--json", "true"],
    ["send", "#general", "x", "--no-json"], ["send", "#general", "see:https://x.example", "--allowUrlAdjacent"], ["send", "#whatever", "x", "--channelId", "C00000001"],
    ["send", "#general", "x", "-n", "1"], ["send", "#general", "x", "--json", "--json"], ["send", "--", "#general", "x"], ["send", "#general", "x", "--", "--json"],
    ["send", "#general", "x", "--as-bot=true"], ["send", "#general", "x", "--code", "a", "--code", "b"], ["send", "#general", "@alice", "--mentions=false"],
    ["send", "#general", "see:https://x.example/内", "--fixUrls"], ["send", "#general", "see:https://x.example", "--allow-url-adjacent", "false"],
    ["send", "#general", "x", "--to"], ["send", "#general", "x", "--any-thread", "--to=#general:1700000100.000100"], ["send", "#general", "x", "-w=other"],
    ["send", "#general", "x", "--workspace", "other", "--as-user", "--json=false"], ["send", "#general", "123"], ["send", "#general", "--", "-x"],
  ].map((args) => ({ name: `shape: ${args.join(" ")}`, args, files: PROFILES_FILE, fixtures: BASE, ...(args.includes("see:https://x.example") ? { racyTail: true } : {}) })),
];

// A recipient in Casablanca: from September 2026 bun's own ICU (Linux,
// Windows) reads the zone's clock an hour ahead of the binary's tz database
// (rs/src/tz.rs READ_DIFFERENTLY_ICU), which has Morocco back on UTC; the
// binary prints its own reading there. Apple's zone data, which bun reads on
// macOS, reads it as the binary does.
const CASABLANCA: InlineFixtures = { ...DM_OPEN, "users.info__user=U00000001": user("U00000001", "alice", { tz: "Africa/Casablanca" }) };
const CASABLANCA_ON_MACOS = "Apple's zone data reads Casablanca's clock as the binary does: compared with bun there (`gate: a recipient in Casablanca, on macOS`)";
const CASABLANCA_ELSEWHERE = "bun's own ICU reads Casablanca's clock an hour ahead of the binary's: answered natively (`gate: a recipient in Casablanca, the binary's reading`)";
sendParity("parity: send's gate, a recipient in Casablanca", [
  { name: "gate: a recipient in Casablanca, on macOS", args: ["send", "D00000001", "x"], env: { SLACK_HUB_ATTRIBUTION: "off" }, fixtures: CASABLANCA, skip: { linux: CASABLANCA_ELSEWHERE, win32: CASABLANCA_ELSEWHERE }, check: has("stdout", "(Africa/Casablanca, recipient)") },
]);
native("native: send's gate, a recipient in Casablanca", [
  {
    name: "gate: a recipient in Casablanca, the binary's reading", args: ["send", "D00000001", "x"], env: { SLACK_HUB_ATTRIBUTION: "off" }, fixtures: CASABLANCA, skip: { darwin: CASABLANCA_ON_MACOS },
    // The gate, answered, its clock line in Morocco's time of the tz
    // database's 2026f: UTC. (The runner writes `<now>` only for the time
    // bun's Intl gives, which on Linux and Windows is an hour ahead.)
    expect: (o) => {
      const utc = (ms: number) => new Intl.DateTimeFormat("en-GB", { timeZone: "UTC", hour12: false, weekday: "short", year: "numeric", month: "2-digit", day: "2-digit", hour: "2-digit", minute: "2-digit" }).format(ms);
      const line = (stamp: string) => `🕐 ${stamp} (Africa/Casablanca, recipient)`;
      const clock = o.stdout.split("\n").find((l) => l.startsWith("🕐 "));
      const now = Date.now();
      expect({ exit: o.exit, clock: [line("<now>"), line(utc(now)), line(utc(now - 60_000))].includes(clock ?? "") ? "UTC" : clock }).toEqual({ exit: 1, clock: "UTC" });
    },
  },
]);

// What the binary leaves to the JavaScript: argv values it does not carry,
// and states it cannot vouch for, before anything is sent.
const HANDED_BACK: Route[] = [
];
sendParity("parity: send's command lines, as yargs reads them", SHAPES.map(q));

// On a terminal the gate names the thread's people (threadMsgLine): the
// parent's and the last three's users.info, asked together.
onATerminal("parity: send's gate on a terminal", [
  { name: "terminal: a thread of people, each named", args: ["send", "#general:1700000000.000100", "x"], fixtures: { ...BASE, "conversations.replies": HISTORY([{ user: "U00000001", ts: "1700000000.000100", text: "root" }, { user: "U00000002", ts: "1700000001.000100", text: "two" }, { user: "U00000003", ts: "1700000002.000100", text: "" }, { user: "U00000005", ts: "1700000003.000100", text: "four" }]) }, check: all(has("stdout", "@Ca$&rol $$ $` $'"), has("stdout", "@Alice: root — THREAD REPLY")) },
].map(q));
handedBack("parity: send states handed back", HANDED_BACK);

// A name with a capital sigma to compare the message's @alice with, lower-
// cased as JavaScript does (Final_Sigma); the message from stdin.
sendParity("parity: send, a capital sigma among the names", [
  { name: "a name with a capital sigma to compare", args: ["send", "#general", "@alice"], fixtures: { ...BASE, "users.list": { ok: true, members: [{ id: "U1", name: "ΣΑΣ" }] } } },
  stdinOnWindows({ name: "the message from stdin, a capital sigma to compare", args: ["send", "#general", "-"], stdin: "piped @alice\n", fixtures: { ...BASE, "users.list": { ok: true, members: [{ id: "U1", name: "ΣΑΣ" }] } }, check: has("stdout", "Message: piped @alice\n") }),
].map(q));
// An option given twice, which yargs makes an array: the TypeScript carries
// the array on, into bun's TypeError (`channelId.startsWith is not a
// function`, `s.match is not a function`) or into the request as it is
// (conversations.open with `users: ["U1", "U2"]`). The binary refuses it
// before anything is sent.
const twice = (key: string) => answers({ stderr: `Error: --${key} was given more than once\n`, exit: 1 });
nativeCases("native: send's options given twice", [
  { name: "twice: --channel-id", args: ["send", "#general", "x", "--channel-id", "C00000001", "--channel-id", "C00000002"], fixtures: BASE, expect: all(twice("channel-id"), noRequests) },
  { name: "twice: --user-id", args: ["send", "@alice", "x", "--user-id", "U1", "--user-id", "U2"], fixtures: BASE, expect: all(twice("user-id"), noRequests) },
  { name: "twice: --to", args: ["send", "#general", "x", "--to", "a", "--to", "b"], fixtures: BASE, expect: all(twice("to"), noRequests) },
].map((c) => ({ ...c, env: QUIET })));

// auth.test's fields of another type, as the gate's templates write them.
sendParity("parity: send, auth.test's ids of another type", [
  { name: "gate: auth.test's user id is a number", args: ["send", "#general", "x"], fixtures: { ...BASE, "auth.test": { ok: true, user_id: 5, user: "me" } }, check: all(exits(1), has("stdout", "  From: @me (5)\n")) },
  { name: "gate: auth.test's user id is a number, a code given", args: ["send", "#general", "x", "--code", "abcd"], fixtures: { ...BASE, "auth.test": { ok: true, user_id: 5, user: "me" } }, check: has("stderr", "Code mismatch (got abcd, expected ") },
].map(q));

// A pack whose choice_patterns cannot be iterated: bun's TypeError (`{} is
// not iterable`, exit 1) in the TypeScript; the binary passes that pack's
// patterns over, as it does a broken pattern, and carries on (rs/src/locales.rs).
native("send: a pack the binary reads past", [
  { name: "a pack whose choice_patterns is an object", args: ["send", "#general", "x"], env: QUIET, files: { "work/.slack-hub/locales/en.json": '{"lang":"en","choice_patterns":{"a":"x"}}' }, fixtures: BASE, expect: (o) => { expect(o.exit).toBe(1); expect(o.stderr).toContain("Rerun with --code="); expect(o.stderr).not.toContain("hint:"); } },
]);


// ─────────────────────────────── the corpus ───────────────────────────────

// The zones the quiet-hours clock accepts, and its clock in each, were
// recorded under bun; this bun must still say the same.
describe("parity: the quiet-hours zones recorded from bun", () => {
  test("rs/quiet.gen.mjs --check", { timeout: 120_000 }, () => {
    const r = spawnSync(process.execPath, [join(ROOT, "rs", "quiet.gen.mjs"), "--check"], { encoding: "utf8" });
    expect({ status: r.status, stderr: r.status === 0 ? "" : r.stderr }).toEqual({ status: 0, stderr: "" });
  });
});

describe("write-text corpus", () => {
  test("bun gives write-text.json's records", { timeout: 60_000 }, () => {
    const file = join(HERE, "write-text.json");
    const records = bunGives();
    if (process.env.PARITY_WRITE_TEXT === "1") writeFileSync(file, JSON.stringify({ records }, null, 1) + "\n");
    expect(JSON.parse(readFileSync(file, "utf8")).records).toEqual(JSON.parse(JSON.stringify(records)));
  });
});
