// Parity: the send family — `reply`, `edit`, `tick`, `delete`, `react`,
// `schedule send|ls|rm` and `doctor` (rs/src/{reply,edit,delete,react,
// schedule,doctor}.rs), against ts/cli.ts.
//
// Every case runs the binary with the real package as its root and
// RUSTIFY_HANDBACK_TRACE set, so an outcome equal to the TypeScript's is the
// binary's own (a hand-back would print the trace line).
//
// Most cases drop the quiet-hours clock (SLACK_QUIET_TZ=Invalid/Zone) and
// attribution (SLACK_HUB_ATTRIBUTION=off); the ones about them keep them,
// with the runner normalising what changes per run.
import { describe, test, expect } from "../harness.ts";
import { spawnSync } from "node:child_process";
import { readlinkSync } from "node:fs";
import { join } from "node:path";
import {
  stdinOnWindows, caseTest, ENABLED, ROOT, RS_IMPL, SELF, TS_IMPL, USERS, all, dump, exits, handedBack, has, onATerminal, run, same, user,
  type Case, type InlineFixtures, type Outcome, type Route,
} from "./runner.ts";
import { answers, native as nativeCases } from "./runner.ts";
import { askBuildResolvedText, askBuildText, askBuildVoidText } from "../../ts/ask.ts";
import { pollBuildText } from "../../ts/poll.ts";

const QUIET = { SLACK_QUIET_TZ: "Invalid/Zone", SLACK_HUB_ATTRIBUTION: "off" };
const q = (c: Case): Case => ({ ...c, env: { ...QUIET, ...c.env } });
const NATIVE_ENV = SELF ? {} : { SLACK_HUB_PACKAGE_ROOT: ROOT, RUSTIFY_HANDBACK_TRACE: "1" };

/** TypeScript and binary on one case; the binary must not hand back. */
function familyParity(title: string, cases: Case[]): void {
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
        const rsOut = await run(RS_IMPL, cc, NATIVE_ENV);
        dump(c.name, { ts: tsOut, rs: rsOut });
        same(rsOut, tsOut);
      });
    }
  });
}

const noRequests = (o: Outcome) => expect(o.requests).toEqual([]);
const called = (method: string) => (o: Outcome) => expect(o.requests.some((r) => r.method === method)).toBe(true);
const notCalled = (method: string) => (o: Outcome) => expect(o.requests.some((r) => r.method === method)).toBe(false);
const bodyOf = (method: string, needle: string) => (o: Outcome) => expect(o.requests.find((r) => r.method === method)?.body ?? "").toContain(needle);

// ─────────────────────────────── fixtures ───────────────────────────────

const ME = "U00000009";
const SCOPED_AUTH = { ok: true, team_id: "T00000001", user_id: ME, user: "me", team: "Acme", url: "https://acme.slack.com/", __headers: { "x-oauth-scopes": "chat:write,users:read" } };
const CHANNELS = { ok: true, channels: [{ id: "C00000002", name: "random" }, { id: "C00000001", name: "General" }] };
const HISTORY = (msgs: unknown[]) => ({ ok: true, messages: msgs });
const ROSTER = {
  ok: true,
  members: [
    { id: "U00000001", name: "alice", real_name: "Alice Example", profile: { display_name: "Alice" } },
    { id: "U00000002", name: "bob", real_name: "Bob Example", profile: { display_name: "" } },
    { id: ME, name: "me", real_name: "Me Myself", profile: { display_name: "me" } },
  ],
};
const TS1 = "1700000000.000100";
const TS2 = "1700000100.000100";
const MSGS = [
  { type: "message", user: ME, ts: TS1, text: "the original\nsecond line" },
  { type: "message", user: ME, ts: TS2, text: "[ops] status: ⬜ 1. build\n⬜ 2. test\n✅ 3. lint" },
];
const BASE: InlineFixtures = {
  "auth.test": SCOPED_AUTH,
  "conversations.list": CHANNELS,
  "conversations.replies": HISTORY(MSGS),
  "chat.getPermalink": { ok: true, permalink: "https://acme.slack.com/archives/C00000001/p1700000000000100" },
  "users.list": ROSTER,
  "reactions.add": { ok: true },
  "reactions.remove": { ok: true },
  ...USERS,
};
const BOT = "xoxb-bot";
const BOT_AUTH = { ok: true, user_id: "U000000B0", user: "deploy-bot", bot_id: "B000000B0", team: "Acme", __headers: { "x-oauth-scopes": "chat:write, im:write,im:history,im:read" } };
const BOT_FX: InlineFixtures = {
  ...BASE,
  "auth.test": { __byAuth: { [`Bearer ${BOT}`]: BOT_AUTH, "*": SCOPED_AUTH } },
  "conversations.list__limit=200&types=im": { ok: true, channels: [] },
  "conversations.open": { ok: true, channel: { id: "D000000B1" } },
  "bots.info": { ok: true, bot: { app_id: "A00000001", user_id: "U000000B0" } },
};
const DM_INFO = (id: string, uid: string) => ({ [`conversations.info__channel=${id}`]: { ok: true, channel: { id, is_im: true, user: uid } } });

// ─────────────────────────────── react ───────────────────────────────

const OPS_ID = { ".config/slack-hub/settings.yml": "identities:\n  ops: {kind: bot, env: OPS}\n" };
const REACT: Case[] = [
  { name: "react: an emoji on #general:<ts>", args: ["react", `#general:${TS1}`, "eyes"], fixtures: BASE, check: all(exits(0), has("stdout", `✓ Reacted :eyes: (ts: ${TS1})\n`), bodyOf("reactions.add", `{"channel":"C00000001","timestamp":"${TS1}","name":"eyes"}`)) },
  { name: "react: the colons come off", args: ["react", `#general:${TS1}`, ":white_check_mark:"], fixtures: BASE, check: has("stdout", ":white_check_mark: (ts:") },
  { name: "react: one colon each end only", args: ["react", `#general:${TS1}`, ":::"], fixtures: BASE },
  { name: "react: --remove", args: ["react", `#general:${TS1}`, "eyes", "--remove"], fixtures: BASE, check: all(has("stdout", "✓ Removed :eyes:"), called("reactions.remove")) },
  { name: "react: --channel-id, no lookup", args: ["react", `#whatever:${TS1}`, "eyes", "--channel-id", "C00000005"], fixtures: BASE, check: notCalled("conversations.list") },
  { name: "react: a permalink", args: ["react", "https://acme.slack.com/archives/C00000003/p1700000000000100", "eyes"], fixtures: BASE, check: bodyOf("reactions.add", '"channel":"C00000003"') },
  { name: "react: an ISO ts", args: ["react", "#general:2023-11-14T22:13:20.000100", "eyes"], fixtures: BASE, check: has("stdout", TS1) },
  { name: "react: a number for an emoji", args: ["react", `#general:${TS1}`, "100"], fixtures: BASE, check: bodyOf("reactions.add", '"name":"100"') },
  { name: "react: no ts", args: ["react", "#general", "eyes"], fixtures: BASE, check: all(exits(2), has("stderr", "Error: target must embed a message ts"), noRequests) },
  { name: "react: a bad ISO ts", args: ["react", "#general:2023-11-14T22:13:20", "eyes"], fixtures: BASE, check: all(exits(1), has("stderr", "Invalid message timestamp")) },
  { name: "react: already reacted", args: ["react", `#general:${TS1}`, "eyes"], fixtures: { ...BASE, "reactions.add": { ok: false, error: "already_reacted" } }, check: all(exits(1), has("stderr", "Error: you've already added that reaction to the message.")) },
  { name: "react: no such reaction to remove", args: ["react", `#general:${TS1}`, "eyes", "--remove"], fixtures: { ...BASE, "reactions.remove": { ok: false, error: "no_reaction" } }, check: has("stderr", "nothing to remove") },
  { name: "react: not an emoji", args: ["react", `#general:${TS1}`, "nope"], fixtures: { ...BASE, "reactions.add": { ok: false, error: "invalid_name" } }, check: has("stderr", "not a valid emoji shortcode") },
  { name: "react: missing scope", args: ["react", `#general:${TS1}`, "eyes"], fixtures: { ...BASE, "reactions.add": { ok: false, error: "missing_scope" } }, check: has("stderr", "lacks the reactions:write scope") },
  { name: "react: an unknown channel", args: ["react", `#nope:${TS1}`, "eyes"], fixtures: BASE, check: exits(1) },
  { name: "react: an answer that is not JSON", args: ["react", `#general:${TS1}`, "eyes"], fixtures: { ...BASE, "reactions.add": { __raw: "<html>" } }, check: has("stderr", "is not JSON") },
  { name: "react: @alice:<ts> is the DM", args: ["react", `@alice:${TS1}`, "eyes"], fixtures: { ...BASE, "conversations.list__limit=200&types=im": { ok: true, channels: [{ id: "D00000001", user: "U00000001" }] } }, check: bodyOf("reactions.add", '"channel":"D00000001"') },
  // A bot can post into a public channel it is not in (chat:write.public),
  // not react there: it joins (conversations.join) and reacts once more.
  { name: "react: a bot not in the channel joins it", args: ["@ops", "react", `#general:${TS1}`, "eyes"], env: { OPS: "xoxb-ops" }, files: OPS_ID, fixtures: { ...BASE, "reactions.add": { __sequence: [{ ok: false, error: "not_in_channel" }, { ok: true }] }, "conversations.join": { ok: true, channel: { id: "C00000001" } } }, check: all(exits(0), (o) => expect(o.requests.filter((r) => r.http === "POST").map((r) => r.method)).toEqual(["reactions.add", "conversations.join", "reactions.add"])) },
  { name: "react: a bot that cannot join", args: ["@ops", "react", `#general:${TS1}`, "eyes"], env: { OPS: "xoxb-ops" }, files: OPS_ID, fixtures: { ...BASE, "reactions.add": { ok: false, error: "not_in_channel" }, "conversations.join": { ok: false, error: "method_not_supported_for_channel_type" } }, check: all(exits(1), has("stderr", "Could not join channel to add reaction: Slack error on conversations.join: method_not_supported_for_channel_type")) },
  { name: "react: a bot that joins, then is refused again", args: ["@ops", "react", `#general:${TS1}`, "eyes"], env: { OPS: "xoxb-ops" }, files: OPS_ID, fixtures: { ...BASE, "reactions.add": { ok: false, error: "not_in_channel" }, "conversations.join": { ok: true } }, check: all(exits(1), (o) => expect(o.requests.filter((r) => r.method === "reactions.add").length).toBe(2)) },
  { name: "react: a user token is not made to join", args: ["react", `#general:${TS1}`, "eyes"], fixtures: { ...BASE, "reactions.add": { ok: false, error: "not_in_channel" } }, check: notCalled("conversations.join") },
  { name: "react: a bot in a DM is not made to join", args: ["@ops", "react", `D00000001:${TS1}`, "eyes"], env: { OPS: "xoxb-ops" }, files: OPS_ID, fixtures: { ...BASE, "reactions.add": { ok: false, error: "not_in_channel" } }, check: notCalled("conversations.join") },
  { name: "react: an xoxc profile sends its cookie", args: ["react", `#general:${TS1}`, "eyes", "-w", "acme-alice"], files: { ".config/slack-cli/profiles.json": JSON.stringify({ profiles: { "acme-alice": { token: "xoxc-acme-alice", team: "Acme", teamId: "T00000001", url: "https://acme.slack.com/", user: "alice", identity: "alice@example.com" } }, users: { "alice@example.com": { cookie: "xoxd-shared", source: "chrome:Default" } } }) }, fixtures: BASE, check: (o) => expect(o.requests.at(-1)?.cookie).toBe("d=xoxd-shared") },
];

// ─────────────────────────────── delete ───────────────────────────────

const DELETE: Case[] = [
  { name: "delete: the gate", args: ["delete", `#general:${TS1}`], fixtures: BASE, check: all(exits(1), has("stdout", "--- Deleting message -------------------------\n  From: @me (U00000009) — Acme\n  → #general (C00000001) at 2023-11-14T22:13:20.000100\n  the original\n  second line\n"), has("stderr", "Rerun with --code="), notCalled("chat.delete")) },
  { name: "delete: the clock", args: ["delete", `#general:${TS1}`], env: { SLACK_QUIET_TZ: null, SLACK_QUIET_START: "0", SLACK_QUIET_END: "24" }, fixtures: BASE, check: has("stdout", "🕐 <now> (Asia/Tokyo, sender — recipient's timezone unknown)\n⚠ QUIET HOURS") },
  { name: "delete: a wrong code", args: ["delete", `#general:${TS1}`, "--code", "zzzz"], fixtures: BASE, check: has("stderr", "Code mismatch (got zzzz, expected ") },
  { name: "delete: --code twice never matches", args: ["delete", `#general:${TS1}`, "--code", "a", "--code", "b"], fixtures: BASE, check: has("stderr", "Code mismatch (got a,b, expected ") },
  { name: "delete: a raw channel id is named from conversations.info", args: ["delete", `https://acme.slack.com/archives/C00000001/p1700000000000100`], fixtures: { ...BASE, "conversations.info__channel=C00000001": { ok: true, channel: { id: "C00000001", name: "general" } } }, check: has("stdout", "#general (C00000001)") },
  { name: "delete: --channel-id", args: ["delete", `#x:${TS1}`, "--channel-id", "C00000001"], fixtures: BASE, check: has("stdout", "  → #x (C00000001)") },
  { name: "delete: a DM id names its other person", args: ["delete", `#D00000001:${TS1}`], fixtures: { ...BASE, ...DM_INFO("D00000001", "U00000001") }, check: has("stdout", "  → @Alice (D00000001) at ") },
  { name: "delete: a DM id with --channel-id", args: ["delete", `#D00000001:${TS1}`, "--channel-id", "D00000002"], fixtures: { ...BASE, "conversations.info__channel=D00000002": { ok: true, channel: { id: "D00000002", is_im: true } } }, check: has("stdout", "  → D00000002 at ") },
  { name: "delete: not there", args: ["delete", `#general:1700000999.000100`], fixtures: BASE, check: all(exits(1), has("stderr", "Message not found at ts=1700000999.000100 in channel C00000001")) },
  { name: "delete: no ts", args: ["delete", "#general"], fixtures: BASE, check: all(exits(2), noRequests) },
  { name: "delete: replies refused", args: ["delete", `#general:${TS1}`], fixtures: { ...BASE, "conversations.replies": { ok: false, error: "channel_not_found" } }, check: all(exits(1), has("stderr", "Slack error on conversations.replies")) },
  { name: "delete: an unknown channel", args: ["delete", `#nope:${TS1}`], fixtures: BASE, check: exits(1) },
  { name: "delete: no auth.test", args: ["delete", `#general:${TS1}`], fixtures: { ...BASE, "auth.test": { ok: false, error: "invalid_auth" } }, check: has("stdout", "(unknown — auth.test failed)") },
  { name: "delete: a message with no text", args: ["delete", `#general:${TS1}`], fixtures: { ...BASE, "conversations.replies": HISTORY([{ ts: TS1, files: [{}] }]) } },
  { name: "delete: --as-bot, @alice's DM with the bot", args: ["delete", `@alice:${TS1}`, "--as-bot"], env: { SLACK_BOT_TOKEN: BOT }, fixtures: BOT_FX, check: all(has("stdout", "@deploy-bot (U000000B0) — Acme [as bot]"), (o) => expect(o.requests.find((r) => r.method === "conversations.open")?.auth).toBe(`Bearer ${BOT}`)) },
  { name: "delete: --as-bot with --channel-id opens no DM", args: ["delete", `@alice:${TS1}`, "--as-bot", "--channel-id", "D00000001"], env: { SLACK_BOT_TOKEN: BOT }, fixtures: BOT_FX, check: notCalled("conversations.open") },
  { name: "delete: --as-bot, a channel", args: ["delete", `#general:${TS1}`, "--as-bot"], env: { SLACK_BOT_TOKEN: BOT }, fixtures: BOT_FX, check: notCalled("conversations.open") },
  { name: "delete: --as-bot, @nobody", args: ["delete", `@nobody:${TS1}`, "--as-bot"], env: { SLACK_BOT_TOKEN: BOT }, fixtures: BOT_FX, check: all(exits(1), has("stderr", "Error: could not resolve @nobody to the bot's DM.\n"), has("stderr", "Tip: pass the message permalink, or --channel-id <D…>, to skip the lookup.")) },
  { name: "delete: --as-bot without a bot token", args: ["delete", `#general:${TS1}`, "--as-bot"], fixtures: BASE, check: all(exits(1), has("stderr", "Error: --as-bot needs a bot token"), noRequests) },
  { name: "delete: --as-bot, a bad ISO ts", args: ["delete", "@alice:2023-11-14T22:13:20", "--as-bot"], env: { SLACK_BOT_TOKEN: BOT }, fixtures: BOT_FX, check: all(exits(1), has("stderr", "Invalid message timestamp")) },
];
const DELETED: Case[] = [
  { name: "deleted: chat.delete", args: ["delete", `#general:${TS1}`], fixtures: BASE, check: all(exits(0), has("stdout", `✓ Deleted (ts: ${TS1})\n`), bodyOf("chat.delete", `{"channel":"C00000001","ts":"${TS1}"}`)) },
  { name: "deleted: refused, in Slack's words", args: ["delete", `#general:${TS1}`], fixtures: { ...BASE, "chat.delete": { ok: false, error: "cant_delete_message" } }, check: all(exits(1), has("stderr", "Slack error on chat.delete: cant_delete_message")) },
  { name: "deleted: message_not_found is not reworded", args: ["delete", `#general:${TS1}`], fixtures: { ...BASE, "chat.delete": { ok: false, error: "message_not_found" } }, check: has("stderr", "Slack error on chat.delete: message_not_found") },
  { name: "deleted: as the bot", args: ["delete", `@alice:${TS1}`, "--as-bot"], env: { SLACK_BOT_TOKEN: BOT }, fixtures: BOT_FX, check: (o) => expect(o.requests.find((r) => r.method === "chat.delete")?.auth).toBe(`Bearer ${BOT}`) },
];

// ─────────────────────────────── schedule ───────────────────────────────

const AT = "2026-12-25T10:00";
const LOCALTIME_LINKED = ((): boolean => {
  try {
    readlinkSync("/etc/localtime");
    return true;
  } catch {
    return false;
  }
})();
const SCHED: InlineFixtures = {
  ...BASE,
  "chat.scheduledMessages.list": { ok: true, scheduled_messages: [
    { id: "Q00000001", channel_id: "C00000001", post_at: 1798160400, text: "first line\nsecond line" },
    { id: "Q00000002", channel_id: "C00000002", post_at: 1798160400.5, text: `${"long ".repeat(20)}end` },
    { id: "Q00000003", channel_id: "D00000001", post_at: "1798160401", text: "日本語のテキスト😀" },
    { channel_id: "C00000001", post_at: 0, text: "" },
    { id: "Q00000005", channel_id: "C00000001", post_at: -1.5, text: `${"a".repeat(79)}😀 cut in half` },
  ] },
};
const SCHEDULE: Case[] = [
  { name: "schedule send: the gate", args: ["schedule", "send", "#general", "see you", "--at", AT], fixtures: SCHED, check: all(exits(1), has("stdout", "--- Scheduling message -----------------------\n  From:    @me (U00000009) — Acme\n  To:      #general\n  At:      2026-12-25 10:00:00 GMT+9 (local) / 2026-12-25T01:00:00.000Z (Unix: 1798160400)\n  Message: see you\n")) },
  { name: "schedule send: a Unix ts", args: ["schedule", "send", "#general", "x", "--at", "1798160400"], fixtures: SCHED, check: has("stdout", "(Unix: 1798160400)") },
  { name: "schedule send: a space for the T", args: ["schedule", "send", "#general", "x", "--at", "2026-12-25 10:00:30.5"], fixtures: SCHED, check: has("stdout", "10:00:30 GMT+9") },
  { name: "schedule send: a date alone is UTC", args: ["schedule", "send", "#general", "x", "--at", "2026-12-25"], fixtures: SCHED, check: has("stdout", "2026-12-25 09:00:00 GMT+9") },
  { name: "schedule send: Z", args: ["schedule", "send", "#general", "x", "--at", "2026-12-25T10:00:00Z"], fixtures: SCHED, check: has("stdout", "19:00:00 GMT+9") },
  { name: "schedule send: an offset", args: ["schedule", "send", "#general", "x", "--at", "2026-12-25T10:00-05:00"], fixtures: SCHED, check: has("stdout", "2026-12-26 00:00:00 GMT+9") },
  { name: "schedule send: in Stockholm, CET", args: ["schedule", "send", "#general", "x", "--at", AT], env: { TZ: "Europe/Stockholm" }, fixtures: SCHED, check: has("stdout", "2026-12-25 10:00:00 CET") },
  { name: "schedule send: in Stockholm in summer, CEST", args: ["schedule", "send", "#general", "x", "--at", "2026-07-01T10:00"], env: { TZ: "Europe/Stockholm" }, fixtures: SCHED, check: has("stdout", "CEST") },
  { name: "schedule send: in New York, a hyphen", args: ["schedule", "send", "#general", "x", "--at", AT], env: { TZ: "America/New_York" }, fixtures: SCHED, check: has("stdout", "GMT-5 (local)") },
  { name: "schedule send: in Kolkata", args: ["schedule", "send", "#general", "x", "--at", AT], env: { TZ: "Asia/Calcutta" }, fixtures: SCHED, check: has("stdout", "GMT+5:30") },
  { name: "schedule send: in UTC", args: ["schedule", "send", "#general", "x", "--at", AT], env: { TZ: "UTC" }, fixtures: SCHED, check: has("stdout", "10:00:00 UTC (local)") },
  { name: "schedule send: in the Azores", args: ["schedule", "send", "#general", "x", "--at", "2026-12-25T10:00Z"], env: { TZ: "Atlantic/Azores" }, fixtures: SCHED },
  // --at as `new Date(…)` reads it beyond ISO 8601 (rs/src/js_date.rs; the
  // corpus of tests/parity/post-at.ts has many more).
  ...["Dec 25 2026", "Dec 25 2026 10:00 PM", "December 25, 2026 10:00", "2026/12/25 10:00", "12/25/2026", "12/25/2026 9:30 am", "Dec 25 10:00",
    "Thu, 25 Dec 2026 10:00:00 GMT", "Fri Dec 25 2026 10:00:00 GMT+0900 (Japan Standard Time)", "Dec 25 2026 10:00 +0530", "2026-12-25T10:00+0900",
    "Dec 25 2026 10:00 EST", "25 Dec 2026", "Dez 25 2026", "+275760-09-13", "-000001-01-01", "2041-06-01T00:00", "1999-12-31T23:59"].map((at): Case => ({
    name: `schedule send: --at ${JSON.stringify(at)}`, args: ["schedule", "send", "#general", "x", "--at", at], fixtures: SCHED,
  })),
  // Zones the recorded names leave out: one offset with two names over the
  // years (Istanbul's +3 was EEST, now GMT+3), Morocco's GMT+1.
  { name: "schedule send: in Istanbul", args: ["schedule", "send", "#general", "x", "--at", AT], env: { TZ: "Europe/Istanbul" }, fixtures: SCHED, check: has("stdout", "GMT+3 (local)") },
  { name: "schedule send: in Istanbul, 2015's summer", args: ["schedule", "send", "#general", "x", "--at", "2015-07-01T10:00"], env: { TZ: "Europe/Istanbul" }, fixtures: SCHED, check: has("stdout", "EEST (local)") },
  { name: "schedule send: in Kaliningrad", args: ["schedule", "send", "#general", "x", "--at", AT], env: { TZ: "Europe/Kaliningrad" }, fixtures: SCHED, check: has("stdout", "EET (local)") },
  { name: "schedule send: in Casablanca, 2025", args: ["schedule", "send", "#general", "x", "--at", "2025-12-25T10:00"], env: { TZ: "Africa/Casablanca" }, fixtures: SCHED, check: has("stdout", "GMT+1 (local)") },
  // A local time a DST change skips: the offset before it (2:30 is 3:30);
  // one it repeats: the earlier.
  { name: "schedule send: --at a local time DST skips", args: ["schedule", "send", "#general", "x", "--at", "2026-03-08T02:30"], env: { TZ: "America/New_York" }, fixtures: SCHED, check: has("stdout", "2026-03-08 03:30:00 GMT-4 (local)") },
  { name: "schedule send: --at a local time DST repeats", args: ["schedule", "send", "#general", "x", "--at", "2026-11-01T01:30"], env: { TZ: "America/New_York" }, fixtures: SCHED, check: has("stdout", "2026-11-01 01:30:00 GMT-4 (local)") },
  { name: "schedule send: --at a local time Lord Howe skips half an hour of", args: ["schedule", "send", "#general", "x", "--at", "2026-10-04T02:15"], env: { TZ: "Australia/Lord_Howe" }, fixtures: SCHED },
  // Without TZ the zone is the one /etc/localtime links to (where it is a
  // link); on Windows the one Windows is set to. tests/parity/system-zone.test.ts
  // runs these again with the machine in other zones, on CI.
  ...(LOCALTIME_LINKED || process.platform === "win32" ? [{ name: "schedule send: the machine's own zone", args: ["schedule", "send", "#general", "x", "--at", AT], env: { TZ: null }, fixtures: SCHED }] : []),
  { name: "schedule send: --at=", args: ["schedule", "send", "#general", "x", "--at="], fixtures: SCHED, check: all(exits(1), has("stderr", "Cannot parse time: \n")) },
  { name: "schedule send: in a thread", args: ["schedule", "send", `#general:${TS1}`, "x", "--at", AT], fixtures: SCHED, check: has("stdout", `  To:      #general (thread ${TS1})\n`) },
  { name: "schedule send: a permalink's thread", args: ["schedule", "send", "https://acme.slack.com/archives/C00000001/p1700000100000100?thread_ts=1700000000.000100&cid=C00000001", "x", "--at", AT], fixtures: SCHED, check: has("stdout", "  To:      C00000001 (thread 1700000000.000100)") },
  { name: "schedule send: --channel-id is said", args: ["schedule", "send", "#general", "x", "--at", AT, "--channel-id", "C00000002"], fixtures: SCHED, check: has("stdout", "  To:      #general  [--channel-id C00000002 → C00000002]\n") },
  { name: "schedule send: --user-id opens the DM", args: ["schedule", "send", "@alice", "x", "--at", AT, "--user-id", "U00000001", "--channel-id", "C00000002"], fixtures: { ...SCHED, "conversations.open": { ok: true, channel: { id: "D00000001" } } }, check: has("stdout", "[--user-id U00000001 → C00000002]") },
  { name: "schedule send: --user-id alone", args: ["schedule", "send", "@alice", "x", "--at", AT, "--user-id", "U00000001"], fixtures: { ...SCHED, "conversations.open": { ok: true, channel: { id: "D00000001" } } }, check: all(called("conversations.open"), has("stdout", "[--user-id U00000001 → D00000001]")) },
  { name: "schedule send: a DM to yourself", args: ["schedule", "send", "#x", "remind me", "--at", AT, "--channel-id", "D00000009"], fixtures: { ...SCHED, ...DM_INFO("D00000009", ME) }, check: has("stderr", "Warning: \"#x\" is a DM to yourself — Slack will NOT notify you when this fires.\n  To be notified, schedule it as the bot:  slack schedule send '#x' '...' --at '2026-12-25T10:00' --as-bot\n") },
  { name: "schedule send: the recipient's zone at post_at", args: ["schedule", "send", "#x", "x", "--at", AT, "--channel-id", "D00000001"], env: { SLACK_QUIET_TZ: null, SLACK_QUIET_START: "0", SLACK_QUIET_END: "24" }, fixtures: { ...SCHED, ...DM_INFO("D00000001", "U00000001"), "users.info__user=U00000001": user("U00000001", "alice", { tz: "America/New_York" }) }, check: has("stdout", "🕐 Thu, 24/12/2026, 20:00 (America/New_York, recipient)\n⚠ QUIET HOURS") },
  { name: "schedule send: the sender's zone at post_at", args: ["schedule", "send", "#general", "x", "--at", AT], env: { SLACK_QUIET_TZ: null, SLACK_QUIET_START: "9", SLACK_QUIET_END: "11" }, fixtures: SCHED, check: has("stdout", "🕐 Fri, 25/12/2026, 10:00 (Asia/Tokyo, sender — recipient's timezone unknown)\n⚠ QUIET HOURS (9:00-11:00)") },
  { name: "schedule send: an empty message", args: ["schedule", "send", "#general", "  ", "--at", AT], fixtures: SCHED, check: all(exits(1), has("stderr", "Error: message is empty"), noRequests) },
  { name: "schedule send: no --at", args: ["schedule", "send", "#general", "x"], fixtures: SCHED, check: exits(1) },
  { name: "schedule send: a time that is no date", args: ["schedule", "send", "#general", "x", "--at", "tomorrow"], fixtures: SCHED, check: all(exits(1), has("stderr", "Cannot parse time: tomorrow"), called("conversations.list")) },
  { name: "schedule send: --user-id, then no date", args: ["schedule", "send", "@alice", "x", "--at", "soon", "--user-id", "U00000001"], fixtures: SCHED, check: all(exits(1), has("stderr", "Cannot parse time: soon"), called("conversations.open")) },
  { name: "schedule send: past what a Date holds", args: ["schedule", "send", "#general", "x", "--at", "99999999999999999999"], fixtures: SCHED, check: all(exits(1), has("stderr", "Invalid Date")) },
  { name: "schedule send: a glued URL", args: ["schedule", "send", "#general", "see:https://x.example", "--at", AT], fixtures: SCHED, check: all(exits(1), has("stderr", "Ambiguous URL boundary"), noRequests) },
  { name: "schedule send: a glued URL, allowed", args: ["schedule", "send", "#general", "see:https://x.example", "--at", AT, "--allow-url-adjacent"], fixtures: SCHED, check: has("stderr", "⚠ Warning: Ambiguous URL boundary") },
  { name: "schedule send: an unknown channel", args: ["schedule", "send", "#nope", "x", "--at", AT], fixtures: SCHED, check: exits(1) },
  { name: "schedule send: an alias", args: ["schedule", "send", "standup", "x", "--at", AT], files: { "work/.slack-hub/settings.yml": `subscriptions:\n  standup:\n    channel: C00000001\n    thread_ts: "${TS1}"\n` }, fixtures: SCHED, check: has("stdout", `  To:      C00000001 (thread ${TS1})`) },
  { name: "schedule send: --as-bot, @alice's DM with the bot", args: ["schedule", "send", "@alice", "x", "--at", AT, "--as-bot"], env: { SLACK_BOT_TOKEN: BOT }, fixtures: { ...BOT_FX, "chat.scheduledMessages.list": SCHED["chat.scheduledMessages.list"] }, check: all(has("stdout", "[as bot]"), (o) => expect(o.requests.find((r) => r.method === "conversations.open")?.auth).toBe(`Bearer ${BOT}`)) },
  { name: "schedule send: --as-bot, @nobody", args: ["schedule", "send", "@nobody", "x", "--at", AT, "--as-bot"], env: { SLACK_BOT_TOKEN: BOT }, fixtures: BOT_FX, check: all(exits(1), has("stderr", "Error: could not resolve @nobody to a user for the bot DM.")) },
  { name: "schedule send: --as-bot without a bot token", args: ["schedule", "send", "#general", "x", "--at", AT, "--as-bot"], fixtures: BASE, check: all(exits(1), has("stderr", "Error: --as-bot needs a bot token"), noRequests) },
];
const SCHEDULED: Case[] = [
  { name: "scheduled: chat.scheduleMessage", args: ["schedule", "send", "#general", "see you", "--at", AT], fixtures: SCHED, check: all(exits(0), has("stdout", "✓ Scheduled (id: Q00000001, at: 2026-12-25T01:00:00.000Z)\n"), bodyOf("chat.scheduleMessage", '{"channel":"C00000001","text":"see you","post_at":1798160400,"blocks":[{"type":"markdown","text":"see you"}]}')) },
  { name: "scheduled: in a thread", args: ["schedule", "send", `#general:${TS1}`, "x", "--at", AT], fixtures: SCHED, check: bodyOf("chat.scheduleMessage", `"thread_ts":"${TS1}"`) },
  { name: "scheduled: refused, in Slack's words", args: ["schedule", "send", "#general", "x", "--at", AT], fixtures: { ...SCHED, "chat.scheduleMessage": { ok: false, error: "time_in_past" } }, check: all(exits(1), has("stderr", "Slack error on chat.scheduleMessage: time_in_past")) },
  { name: "scheduled: no id", args: ["schedule", "send", "#general", "x", "--at", AT], fixtures: { ...SCHED, "chat.scheduleMessage": { ok: true } }, check: has("stdout", "(id: , at:") },
  { name: "scheduled: as the bot, to a DM", args: ["schedule", "send", "@alice", "x", "--at", AT, "--as-bot"], env: { SLACK_BOT_TOKEN: BOT }, fixtures: { ...BOT_FX, "conversations.open": { ok: true, channel: { id: "D00000001" } } }, check: all(has("stderr", "  Scheduled as the bot — the user token cannot see or cancel it. Use the same flag:\n    slack schedule ls --as-bot\n    slack schedule rm '@alice' Q00000001 --as-bot\n"), has("stderr", "Note: if @alice can't reply")) },
  { name: "scheduled: as the bot, missing scopes", args: ["schedule", "send", "@alice", "x", "--at", AT, "--as-bot"], env: { SLACK_BOT_TOKEN: BOT }, fixtures: { ...BOT_FX, "conversations.open": { ok: true, channel: { id: "D00000001" } }, "auth.test": { __byAuth: { [`Bearer ${BOT}`]: { ...BOT_AUTH, __headers: { "x-oauth-scopes": "chat:write" } }, "*": SCOPED_AUTH } } }, check: has("stderr", "⚠ This bot CANNOT send DMs") },
  { name: "scheduled: as the bot, to a channel", args: ["schedule", "send", "#general", "x", "--at", AT, "--as-bot"], env: { SLACK_BOT_TOKEN: BOT }, fixtures: BOT_FX, check: notCalled("bots.info") },
];
const SCHEDULE_LS: Case[] = [
  { name: "schedule ls: every one", args: ["schedule", "ls"], fixtures: SCHED, check: all(exits(0), has("stdout", "Q00000001  2026-12-25T01:00:00.000Z  [C00000001]  first line\n")) },
  { name: "schedule list: the alias", args: ["schedule", "list"], fixtures: SCHED },
  { name: "schedule ls: none", args: ["schedule", "ls"], fixtures: { ...BASE, "chat.scheduledMessages.list": { ok: true, scheduled_messages: [] } }, check: has("stdout", "(no scheduled messages)\n") },
  { name: "schedule ls: no list at all", args: ["schedule", "ls"], fixtures: { ...BASE, "chat.scheduledMessages.list": { ok: true } }, check: has("stdout", "(no scheduled messages)\n") },
  { name: "schedule ls: --channel-id", args: ["schedule", "ls", "--channel-id", "C00000002"], fixtures: { ...SCHED, "chat.scheduledMessages.list__channel=C00000002": { ok: true, scheduled_messages: [] } }, check: (o) => expect(o.requests[0]?.params).toEqual({ channel: "C00000002" }) },
  { name: "schedule ls: --target", args: ["schedule", "ls", "--target", "#general"], fixtures: SCHED, check: called("conversations.list") },
  { name: "schedule ls: a target as a positional", args: ["schedule", "ls", "#general"], fixtures: SCHED, check: all(exits(1), has("stderr", "Unknown argument: #general")) },
  { name: "schedule ls: refused", args: ["schedule", "ls"], fixtures: { ...BASE, "chat.scheduledMessages.list": { ok: false, error: "missing_scope" } }, check: all(exits(1), has("stderr", "Slack error on chat.scheduledMessages.list?: missing_scope")) },
  { name: "schedule ls: --as-bot", args: ["schedule", "ls", "--as-bot"], env: { SLACK_BOT_TOKEN: BOT }, fixtures: { ...BOT_FX, "chat.scheduledMessages.list": SCHED["chat.scheduledMessages.list"] }, check: (o) => expect(o.requests[0]?.auth).toBe(`Bearer ${BOT}`) },
  { name: "schedule ls: --as-bot --target @alice", args: ["schedule", "ls", "--as-bot", "--target", "@alice"], env: { SLACK_BOT_TOKEN: BOT }, fixtures: { ...BOT_FX, "chat.scheduledMessages.list": SCHED["chat.scheduledMessages.list"] }, check: called("conversations.open") },
  { name: "schedule ls: --as-bot --channel-id opens no DM", args: ["schedule", "ls", "--asBot", "--target", "@alice", "--channel-id", "D00000001"], env: { SLACK_BOT_TOKEN: BOT }, fixtures: BOT_FX, check: notCalled("conversations.open") },
  { name: "schedule ls: --as-bot --target @nobody", args: ["schedule", "ls", "--as-bot", "--target", "@nobody"], env: { SLACK_BOT_TOKEN: BOT }, fixtures: BOT_FX, check: all(exits(1), has("stderr", "User not found: @nobody")) },
  { name: "schedule ls: --as-bot without a bot token", args: ["schedule", "ls", "--as-bot"], fixtures: BASE, check: all(exits(1), noRequests) },
];
const SCHEDULE_RM: Case[] = [
  { name: "schedule rm: the gate", args: ["schedule", "rm", "#general", "Q00000001"], fixtures: SCHED, check: all(exits(1), has("stdout", "--- Deleting scheduled message ---------------\n  From:    @me (U00000009) — Acme\n  Channel: #general\n  ID:      Q00000001\n")) },
  { name: "schedule rm: --channel-id is said", args: ["schedule", "rm", "#general", "Q00000001", "--channel-id", "C00000002"], fixtures: SCHED, check: has("stdout", "  Channel: #general  [--channel-id C00000002 → C00000002]\n") },
  { name: "schedule rm: --as-bot @alice", args: ["schedule", "rm", "@alice", "Q00000001", "--as-bot"], env: { SLACK_BOT_TOKEN: BOT }, fixtures: BOT_FX, check: all(has("stdout", "[as bot]"), called("conversations.open")) },
  { name: "schedule rm: --as-bot @nobody", args: ["schedule", "rm", "@nobody", "Q00000001", "--as-bot"], env: { SLACK_BOT_TOKEN: BOT }, fixtures: BOT_FX, check: all(exits(1), has("stderr", "User not found: @nobody")) },
  { name: "schedule rm: an unknown channel", args: ["schedule", "rm", "#nope", "Q1"], fixtures: SCHED, check: exits(1) },
  { name: "schedule rm: a thread target is not split", args: ["schedule", "rm", `#general:${TS1}`, "Q1"], fixtures: SCHED, check: exits(1) },
];
const SCHEDULE_RMD: Case[] = [
  { name: "schedule rm, confirmed", args: ["schedule", "rm", "#general", "Q00000001"], fixtures: SCHED, check: all(exits(0), has("stdout", "✓ Deleted scheduled message Q00000001\n"), bodyOf("chat.deleteScheduledMessage", '{"channel":"C00000001","scheduled_message_id":"Q00000001"}')) },
  { name: "schedule rm, refused", args: ["schedule", "rm", "#general", "Q00000001"], fixtures: { ...SCHED, "chat.deleteScheduledMessage": { ok: false, error: "invalid_scheduled_message_id" } }, check: all(exits(1), has("stderr", "Slack error on chat.deleteScheduledMessage: invalid_scheduled_message_id")) },
  { name: "schedule rm, as the bot", args: ["schedule", "rm", "@alice", "Q00000001", "--as-bot"], env: { SLACK_BOT_TOKEN: BOT }, fixtures: BOT_FX, check: (o) => expect(o.requests.at(-1)?.auth).toBe(`Bearer ${BOT}`) },
];

// ─────────────────────────────── doctor ───────────────────────────────

const DOCTOR: Case[] = [
  { name: "doctor: every scope", args: ["doctor"], env: { SLACK_BOT_TOKEN: BOT }, fixtures: BOT_FX, check: all(exits(0), has("stdout", "✓ Bot DM scopes are complete (send + read replies).\n"), has("stdout", "  Bot user:       U000000B0\n  App ID:         A00000001\n  Granted scopes: chat:write, im:write, im:history, im:read\n")) },
  { name: "doctor: no reply scopes", args: ["doctor"], env: { SLACK_BOT_TOKEN: BOT }, fixtures: { ...BOT_FX, "auth.test": { ...BOT_AUTH, __headers: { "x-oauth-scopes": "chat:write,im:write" } } }, check: all(exits(1), has("stdout", "⚠ This bot can send DMs, but the user's replies will NOT be readable.")) },
  { name: "doctor: cannot send", args: ["doctor"], env: { SLACK_BOT_TOKEN: BOT }, fixtures: { ...BOT_FX, "auth.test": { ...BOT_AUTH, __headers: { "x-oauth-scopes": "im:read" } } }, check: has("stdout", "missing scope(s): chat:write, im:write.") },
  { name: "doctor: no scopes reported, no bot id", args: ["doctor"], env: { SLACK_BOT_TOKEN: BOT }, fixtures: { ...BOT_FX, "auth.test": { ok: true, user_id: "" } }, check: all(has("stdout", "  Bot user:       (unknown)\n  App ID:         (unknown — bots.info unavailable)\n  Granted scopes: (none reported)\n"), notCalled("bots.info")) },
  { name: "doctor: bots.info refused", args: ["doctor"], env: { SLACK_BOT_TOKEN: BOT }, fixtures: { ...BOT_FX, "auth.test": BOT_AUTH, "bots.info": { ok: false, error: "bot_not_found" } }, check: has("stdout", "https://api.slack.com/apps → App Home") },
  { name: "doctor: auth.test refused", args: ["doctor"], env: { SLACK_BOT_TOKEN: BOT }, fixtures: { ...BOT_FX, "auth.test": { ok: false, error: "invalid_auth" } }, check: all(exits(1), has("stderr", "Slack error on auth.test: invalid_auth")) },
  { name: "doctor: rate limited", args: ["doctor"], env: { SLACK_BOT_TOKEN: BOT }, fixtures: { ...BOT_FX, "auth.test": { ok: false, error: "ratelimited", __status: 429, __retryAfter: "7" } }, check: exits(1) },
  { name: "doctor: no bot token", args: ["doctor"], fixtures: BASE, check: all(exits(1), has("stderr", "Error: slack doctor checks the bot token, but no xoxb- token was found."), noRequests) },
  { name: "doctor: a SLACK_BOT_TOKEN that is not xoxb-", args: ["doctor"], env: { SLACK_BOT_TOKEN: "xoxp-nope" }, fixtures: BASE, check: exits(1) },
];

// ─────────────────────────────── reply ───────────────────────────────

const LINK1 = "https://acme.slack.com/archives/C00000001/p1700000000000100";
const LINK2 = "https://acme.slack.com/archives/C00000001/p1700000100000100";
const SUBS = `subscriptions:\n  standup:\n    channel: C00000001\n    thread_ts: "${TS1}"\n  general:\n    channel: C00000001\n`;
const scope = (yml: string, local?: string): Record<string, string> => ({ "work/.slack-hub/settings.yml": yml, ...(local === undefined ? {} : { "work/.slack-hub/settings.local.yml": local }) });
const REPLY_FX: InlineFixtures = { ...BASE, "conversations.history": HISTORY([]) };
const REPLY: Case[] = [
  { name: "reply: #general:<ts>", args: ["reply", `#general:${TS1}`, "on it"], fixtures: REPLY_FX, check: all(exits(1), has("stdout", "THREAD REPLY"), has("stdout", "  Message: on it\n")) },
  { name: "reply: the scope's prefix", args: ["reply", `#general:${TS1}`, "on it"], files: scope("prefix: \"[ops]\"\n"), fixtures: REPLY_FX, check: has("stdout", "  Message: [ops] on it\n") },
  { name: "reply: a [lane] list prefix", args: ["reply", `#general:${TS1}`, "[ops@mac] on it"], files: scope("prefix: [ops]\n"), fixtures: REPLY_FX, check: has("stdout", "  Message: [ops] on it\n") },
  { name: "reply: --prefix over the scope's", args: ["reply", `#general:${TS1}`, "on it", "--prefix", "bot:"], files: scope("prefix: \"[ops]\"\n"), fixtures: REPLY_FX, check: has("stdout", "  Message: bot: on it\n") },
  { name: "reply: --prefix '' for none", args: ["reply", `#general:${TS1}`, "on it", "--prefix", ""], files: scope("prefix: \"[ops]\"\n"), fixtures: REPLY_FX, check: has("stdout", "  Message: on it\n") },
  { name: "reply: only the prefix", args: ["reply", `#general:${TS1}`, "[ops]"], files: scope("prefix: \"[ops]\"\n"), fixtures: REPLY_FX, check: all(exits(1), has("stderr", "Error: message is empty (only the prefix)"), notCalled("chat.postMessage")) },
  { name: "reply: an alias", args: ["reply", "standup", "on it"], files: scope(SUBS), fixtures: REPLY_FX, check: has("stdout", "THREAD REPLY") },
  { name: "reply: an alias of a channel is no thread", args: ["reply", "general", "on it"], files: scope(SUBS), fixtures: REPLY_FX, check: all(exits(2), has("stderr", "Error: \"general\" is not a thread — reply only posts in threads. For a top-level post use `slack send`.")) },
  { name: "reply: a bare ts in the scope's channel", args: ["reply", TS1, "on it"], files: scope("channel: \"#general\"\n"), fixtures: REPLY_FX, check: has("stdout", "THREAD REPLY") },
  { name: "reply: a bare ts with no channel", args: ["reply", TS1, "on it"], fixtures: REPLY_FX, check: all(exits(2), has("stderr", `Error: a bare ts needs a channel: set \`channel\` in .slack-hub/settings.yml, or pass #chan:${TS1}`), noRequests) },
  { name: "reply: a permalink is its thread", args: ["reply", LINK2, "on it"], fixtures: { ...REPLY_FX, "conversations.replies__channel=C00000001&limit=1&ts=1700000100.000100": HISTORY([{ ts: TS2, thread_ts: TS1, text: "x" }]) }, check: has("stdout", "THREAD REPLY") },
  { name: "reply: --to alone", args: ["reply", "--to", LINK1, "on it"], fixtures: REPLY_FX, check: has("stdout", "  Message: on it\n") },
  { name: "reply: --to and a dest that agree", args: ["reply", `#general:${TS1}`, "on it", "--to", LINK1], fixtures: REPLY_FX, check: exits(1) },
  { name: "reply: --to and a dest that do not", args: ["reply", `#random:${TS1}`, "on it", "--to", LINK1], fixtures: REPLY_FX, check: all(exits(2), has("stderr", "Error: the message you are answering (1700000000.000100) is in C00000001 thread")) },
  { name: "reply: --any-thread", args: ["reply", `#random:${TS1}`, "on it", "--to", LINK1, "--any-thread"], fixtures: REPLY_FX, check: exits(1) },
  { name: "reply: --to that is no message", args: ["reply", "--to", "#general", "on it"], fixtures: REPLY_FX, check: all(exits(1), has("stderr", "--to needs a message permalink")) },
  { name: "reply: no destination", args: ["reply"], fixtures: REPLY_FX, check: all(exits(1), has("stderr", "Error: message is empty")) },
  { name: "reply: a message but no destination", args: ["reply", "", "on it"], fixtures: REPLY_FX, check: all(exits(2), has("stderr", "Error: reply needs a destination (alias, permalink, #chan:<ts>) or --to <permalink>")) },
  { name: "reply: an empty message", args: ["reply", `#general:${TS1}`, " "], fixtures: REPLY_FX, check: all(exits(1), noRequests) },
  stdinOnWindows({ name: "reply: stdin", args: ["reply", `#general:${TS1}`, "-"], stdin: "from a pipe\n", files: scope("prefix: \"[ops]\"\n"), fixtures: REPLY_FX, check: has("stdout", "  Message: [ops] from a pipe\n") }),
  stdinOnWindows({ name: "reply: stdin with --to", args: ["reply", "--to", LINK1, "-"], stdin: "piped\n", fixtures: REPLY_FX, check: has("stdout", "  Message: piped\n") }),
  stdinOnWindows({ name: "reply: stdin that is `-` itself", args: ["reply", `#general:${TS1}`, "-"], stdin: "-\n", fixtures: REPLY_FX, check: has("stderr", "Error: message is empty") }),
  { name: "reply: an unknown channel", args: ["reply", `#nope:${TS1}`, "x"], fixtures: REPLY_FX, check: exits(1) },
  { name: "reply: restricted, a subscribed thread", args: ["reply", "standup", "on it"], files: scope(`restrict_to_subscriptions: true\nprefix: "[ops]"\n${SUBS}`), fixtures: REPLY_FX, check: has("stdout", "  Message: [ops] on it\n") },
  { name: "reply: restricted, a channel subscription takes its threads", args: ["reply", `#general:${TS2}`, "on it"], files: scope(`restrict_to_subscriptions: true\n${SUBS}`), fixtures: REPLY_FX, check: exits(1) },
  { name: "reply: restricted, not subscribed", args: ["reply", `#random:${TS1}`, "on it"], files: scope(`restrict_to_subscriptions: true\n${SUBS}`), fixtures: REPLY_FX, check: all(exits(2), has("stderr", `Error: C00000002 thread ${TS1} is not one of <tmp>/home/work/.slack-hub's subscriptions (restrict_to_subscriptions)`)) },
  { name: "reply: restricted, --prefix refused", args: ["reply", "standup", "on it", "--prefix", "x"], files: scope(`restrict_to_subscriptions: true\n${SUBS}`), fixtures: REPLY_FX, check: all(exits(2), has("stderr", "is restricted: who it posts as (prefix, as_bot) comes from settings.yml; --prefix / --as-bot are refused")) },
  { name: "reply: restricted, --as-bot refused", args: ["reply", "standup", "on it", "--as-bot"], files: scope(`restrict_to_subscriptions: true\n${SUBS}`), fixtures: REPLY_FX, check: exits(2) },
  { name: "reply: restricted, --no-as-bot as settings say", args: ["reply", "standup", "on it", "--no-as-bot"], files: scope(`restrict_to_subscriptions: true\n${SUBS}`), fixtures: REPLY_FX, check: exits(1) },
  { name: "reply: restricted, the local prefix is not used", args: ["reply", "standup", "on it"], files: scope(`restrict_to_subscriptions: true\n${SUBS}`, "prefix: \"[x]\"\n"), fixtures: REPLY_FX, check: has("stdout", "  Message: on it\n") },
  { name: "reply: settings' as_bot", args: ["reply", `#general:${TS1}`, "on it"], env: { SLACK_BOT_TOKEN: BOT }, files: scope("as_bot: true\n"), fixtures: BOT_FX, check: has("stdout", "[as bot]") },
  { name: "reply: settings' as_bot without a bot token", args: ["reply", `#general:${TS1}`, "on it"], files: scope("as_bot: true\n"), fixtures: REPLY_FX, check: all(exits(1), has("stderr", "--as-bot needs a bot token")) },
  { name: "reply: a settings file that cannot be read", args: ["reply", `#general:${TS1}`, "x"], files: { "work/.slack-hub/settings.yml/": "" }, fixtures: REPLY_FX, check: all(exits(1), has("stderr", "EISDIR")) },
  { name: "reply: --fix-urls and --no-mentions", args: ["reply", `#general:${TS1}`, "see:https://x.example/内 @alice", "--fix-urls", "--no-mentions"], fixtures: REPLY_FX, check: has("stdout", "  Message: see:<https://x.example/>内 @alice\n") },
  { name: "reply: a glued URL, --allowUrlAdjacent", args: ["reply", `#general:${TS1}`, "see:https://x.example", "--allowUrlAdjacent"], fixtures: REPLY_FX, check: has("stderr", "⚠ Warning: Ambiguous URL boundary") },
  { name: "reply: a glued URL", args: ["reply", `#general:${TS1}`, "see:https://x.example"], fixtures: REPLY_FX, racyTail: true, check: all(exits(1), has("stderr", "Ambiguous URL boundary")) },
  { name: "reply: --anyThread", args: ["reply", `#random:${TS1}`, "on it", "--to", LINK1, "--anyThread"], fixtures: REPLY_FX, check: exits(1) },
  { name: "reply: --code twice", args: ["reply", `#general:${TS1}`, "x", "--code", "a", "--code", "b"], fixtures: REPLY_FX, check: has("stderr", "Code mismatch (got a,b,") },
];
const REPLIED: Case[] = [
  { name: "replied: posted with the prefix", args: ["reply", `#general:${TS1}`, "on it"], files: scope("prefix: \"[ops]\"\n"), fixtures: REPLY_FX, check: all(exits(0), bodyOf("chat.postMessage", `{"channel":"C00000001","text":"[ops] on it","blocks":[{"type":"markdown","text":"[ops] on it"}],"thread_ts":"${TS1}"}`)) },
  { name: "replied: --json", args: ["reply", "--to", LINK1, "on it", "--json"], fixtures: REPLY_FX, check: has("stdout", `{"ok":true,"channel":"C00000001","ts":"1700000000.000100","thread_ts":"${TS1}","permalink":`) },
  { name: "replied: --broadcast", args: ["reply", `#general:${TS1}`, "on it", "--broadcast"], fixtures: REPLY_FX, check: bodyOf("chat.postMessage", '"reply_broadcast":true') },
];


// ─────────────────────────────── edit, tick ───────────────────────────────

const ASK_OPEN = askBuildText("Ship it?", "Background.", ["yes", "no"], [], true, "en");
const ASK_OPEN_2 = askBuildText("Ship it today?", "Background.", ["yes", "no"], [], true, "en");
const ASK_DONE = askBuildResolvedText("Ship it?", { answer: "yes", how: "reaction" }, "alice", "en");
const ASK_VOID = askBuildVoidText("Ship it?", "not needed", "en");
const POLL = pollBuildText("Lunch?", "", ["sushi", "ramen"]);
const ON = (text: string, ts = TS1): InlineFixtures => ({ ...BASE, "conversations.replies": HISTORY([{ type: "message", user: ME, ts, text }]) });
const WHO = { SLACK_HUB_ATTRIBUTION: null, SLACK_HUB_AGENT_CLI: "test-cli", SLACK_HUB_AGENT_PID: "4242", SLACK_HUB_AGENT_SESSION: "sess-1", SLACK_HUB_IDENTITY: "me" };
const EDIT: Case[] = [
  { name: "edit: the gate", args: ["edit", `#general:${TS1}`, "the new text"], fixtures: BASE, check: all(exits(1), has("stdout", "--- Editing as -------------------------------\n  From: @me (U00000009) — Acme\n--- Original message -------------------------\n  the original\n  second line\n--- Replacing with ---------------------------\n  the new text\n"), notCalled("chat.update")) },
  { name: "edit: a wrong code", args: ["edit", `#general:${TS1}`, "x", "--code", "zzzz"], fixtures: BASE, check: has("stderr", "Code mismatch (got zzzz, expected ") },
  { name: "edit: the lane tag is kept", args: ["edit", `#general:${TS2}`, "status: done"], files: scope("prefix: \"[ops]\"\n"), fixtures: BASE, check: has("stdout", "  [ops] status: done\n") },
  { name: "edit: a new tag replaces none without a lane prefix", args: ["edit", `#general:${TS2}`, "status: done"], fixtures: BASE, check: has("stdout", "--- Replacing with ---------------------------\n  status: done\n") },
  { name: "edit: mentions", args: ["edit", `#general:${TS1}`, "cc @alice and @nobody"], fixtures: BASE, check: all(has("stdout", "  cc <@U00000001> and @nobody\n"), has("stderr", "warn: ")) },
  { name: "edit: --no-mentions", args: ["edit", `#general:${TS1}`, "cc @alice", "--no-mentions"], fixtures: BASE, check: all(has("stdout", "  cc @alice\n"), notCalled("users.list")) },
  { name: "edit: no escapes", args: ["edit", `#general:${TS1}`, "a\\nb"], fixtures: BASE, check: has("stdout", "  a\\nb\n") },
  { name: "edit: several lines", args: ["edit", `#general:${TS1}`, "one\ntwo"], fixtures: BASE, check: has("stdout", "  one\n  two\n") },
  { name: "edit: a glued URL", args: ["edit", `#general:${TS1}`, "see:https://x.example"], fixtures: BASE, check: all(exits(1), has("stderr", "Ambiguous URL boundary"), notCalled("auth.test")) },
  { name: "edit: a glued URL, allowed", args: ["edit", `#general:${TS1}`, "see:https://x.example", "--allow-url-adjacent"], fixtures: BASE, check: has("stderr", "⚠ Warning: Ambiguous URL boundary") },
  { name: "edit: --fix-urls", args: ["edit", `#general:${TS1}`, "see:https://x.example/内", "--fix-urls"], fixtures: BASE, check: has("stdout", "<https://x.example/>") },
  { name: "edit: a trailing dot is only warned about", args: ["edit", `#general:${TS1}`, "see https://x.example."], fixtures: BASE, check: has("stderr", "⚠ URL ends in punctuation") },
  { name: "edit: not there", args: ["edit", `#general:1700000999.000100`, "x"], fixtures: BASE, check: all(exits(1), has("stderr", "Message not found at ts=1700000999.000100 in channel C00000001")) },
  { name: "edit: no ts", args: ["edit", "#general", "x"], fixtures: BASE, check: all(exits(2), noRequests) },
  { name: "edit: a bad ISO ts", args: ["edit", "#general:2023-11-14T22:13:20", "x"], fixtures: BASE, check: all(exits(1), has("stderr", "Invalid message timestamp")) },
  { name: "edit: replies refused", args: ["edit", `#general:${TS1}`, "x"], fixtures: { ...BASE, "conversations.replies": { ok: false, error: "missing_scope" } }, check: all(exits(1), has("stderr", "Slack error on conversations.replies")) },
  { name: "edit: an open ask made plain is refused", args: ["edit", `#general:${TS1}`, "plain now"], fixtures: ON(ASK_OPEN), check: all(exits(1), has("stderr", "Error: this message is a `slack ask` question (open), and the new text would no longer read back as one (collect could not find the question, the pills or the answer).\n  To retire it:  slack ask --void='#general:1700000000.000100' --reason '…'\n  Edit it anyway with --force.\n"), notCalled("auth.test")) },
  { name: "edit: an open ask made plain, --force", args: ["edit", `#general:${TS1}`, "plain now", "--force"], fixtures: ON(ASK_OPEN), check: has("stdout", "⚠ --force: rewriting a `slack ask` message by hand — collect may no longer read it back\n--- Editing as") },
  { name: "edit: an open ask edited readably", args: ["edit", `#general:${TS1}`, ASK_OPEN_2], fixtures: ON(ASK_OPEN), check: all(exits(1), has("stdout", "--- Editing as")) },
  { name: "edit: an answered ask made open again", args: ["edit", `#general:${TS1}`, ASK_OPEN], fixtures: ON(ASK_DONE), check: has("stderr", "a `slack ask` question (answered), and the new text would turn it back into an OPEN question") },
  { name: "edit: a void ask made plain", args: ["edit", `#general:${TS1}`, "x"], fixtures: ON(ASK_VOID), check: has("stderr", "question (void)") },
  { name: "edit: an open ask answered by hand", args: ["edit", `#general:${TS1}`, ASK_DONE], fixtures: ON(ASK_OPEN), check: has("stdout", "--- Editing as") },
  { name: "edit: a poll made plain", args: ["edit", `#general:${TS1}`, "x"], fixtures: ON(POLL), check: has("stderr", "Error: this message is a `slack poll`, and the new text would no longer read back as one (collect could not find the question, the pills or the answer).\n  Edit it anyway with --force.\n") },
  { name: "edit: a poll made plain, --force", args: ["edit", `#general:${TS1}`, "x", "--force"], fixtures: ON(POLL), check: has("stdout", "rewriting a `slack poll` message") },
  { name: "edit: --as-bot, @alice's DM with the bot", args: ["edit", `@alice:${TS1}`, "hi @alice", "--as-bot"], env: { SLACK_BOT_TOKEN: BOT }, fixtures: BOT_FX, check: all(has("stdout", "[as bot]"), (o) => expect(o.requests.find((r) => r.method === "users.list")?.auth).toBe("Bearer xoxp-fake")) },
  { name: "edit: --channel-id", args: ["edit", `#x:${TS1}`, "x", "--channelId", "C00000001"], fixtures: BASE, check: all(exits(1), notCalled("conversations.list")) },
  { name: "edit: --as-bot without a bot token", args: ["edit", `#general:${TS1}`, "x", "--as-bot"], fixtures: BASE, check: all(exits(1), noRequests) },
  { name: "edit: restricted, not subscribed", args: ["edit", `#random:${TS1}`, "x"], files: scope(`restrict_to_subscriptions: true\n${SUBS}`), fixtures: BASE, check: all(exits(2), has("stderr", "Error: that message is not in one of <tmp>/home/work/.slack-hub's subscriptions (restrict_to_subscriptions)")) },
  { name: "edit: restricted, subscribed", args: ["edit", `#general:${TS1}`, "x"], files: scope(`restrict_to_subscriptions: true\n${SUBS}`), fixtures: BASE, check: exits(1) },
  { name: "edit: restricted, an unknown channel", args: ["edit", `#nope:${TS1}`, "x"], files: scope(`restrict_to_subscriptions: true\n${SUBS}`), fixtures: BASE, check: exits(1) },
  { name: "edit: restricted, no ts", args: ["edit", "#general", "x"], files: scope(`restrict_to_subscriptions: true\n${SUBS}`), fixtures: BASE, check: all(exits(1), has("stderr", "--to needs a message permalink")) },
  { name: "edit: a pack override the parsers read", args: ["edit", `#general:${TS1}`, "x"], files: { "work/.slack-hub/locales/en.json": '{"lang":"en"}' }, fixtures: ON(ASK_OPEN), check: exits(1) },
];
const EDITED: Case[] = [
  { name: "edited: chat.update with blocks", args: ["edit", `#general:${TS1}`, "the new text"], fixtures: BASE, check: all(exits(0), has("stdout", "✓ Edited (ts: 1700000000.000100)\n"), bodyOf("chat.update", `{"channel":"C00000001","ts":"${TS1}","text":"the new text","blocks":[{"type":"markdown","text":"the new text"}]}`)) },
  { name: "edited: an ask goes up plain", args: ["edit", `#general:${TS1}`, ASK_DONE], fixtures: ON(ASK_OPEN), check: (o) => expect(o.requests.find((r) => r.method === "chat.update")?.body).not.toContain("blocks") },
  { name: "edited: forced, coded for it", args: ["edit", `#general:${TS1}`, "plain", "--force"], fixtures: ON(POLL), check: exits(0) },
  { name: "edited: refused, in Slack's words", args: ["edit", `#general:${TS1}`, "x"], fixtures: { ...BASE, "chat.update": { ok: false, error: "cant_update_message" } }, check: all(exits(1), has("stderr", "Slack error on chat.update: cant_update_message")) },
  { name: "edited: no ts back", args: ["edit", `#general:${TS1}`, "x"], fixtures: { ...BASE, "chat.update": { ok: true } }, check: has("stdout", `✓ Edited (ts: ${TS1})`) },
  { name: "edited: metadata and a sent.sqlite row", args: ["edit", `#general:${TS1}`, "x"], env: WHO, fixtures: BASE, check: all(bodyOf("chat.update", '"metadata":{"event_type":"slack_hub_sent","event_payload":{"kind":"edit"'), (o) => expect(o.files[".config/slack-cli/sent.sqlite"]).toContain('"kind": "edit"')) },
  { name: "edited: Slack refuses the metadata", args: ["edit", `#general:${TS1}`, "x"], env: WHO, fixtures: { ...BASE, "chat.update": { __whenBodyIncludes: { needle: "metadata", response: { ok: false, error: "invalid_metadata_format" } } } }, check: (o) => expect(o.requests.filter((r) => r.method === "chat.update").length).toBe(2) },
  { name: "edited: as the bot", args: ["edit", `@alice:${TS1}`, "x", "--as-bot"], env: { ...WHO, SLACK_BOT_TOKEN: BOT }, fixtures: BOT_FX, check: (o) => expect(o.files[".config/slack-cli/sent.sqlite"]).toContain('"as_bot": 1') },
  { name: "edited: the mock keeps the edit", args: ["edit", `#general:${TS1}`, "kept"], rememberEdits: true, fixtures: BASE, check: exits(0) },
];
const TICK: Case[] = [
  { name: "tick: several open items", args: ["tick", `#general:${TS2}`], fixtures: BASE, check: all(exits(2), has("stderr", "Error: several open items (1, 2): name one, e.g. slack tick <target> 1\n")) },
  { name: "tick: item 2", args: ["tick", `#general:${TS2}`, "2"], fixtures: BASE, check: all(exits(1), has("stdout", "  [ops] status: ⬜ 1. build\n  ✅ 2. test\n"), notCalled("users.list")) },
  { name: "tick: already ticked", args: ["tick", `#general:${TS2}`, "3"], fixtures: BASE, check: all(exits(0), has("stdout", "already ticked (3.)\n"), notCalled("auth.test")) },
  { name: "tick: no such item", args: ["tick", `#general:${TS2}`, "9"], fixtures: BASE, check: all(exits(2), has("stderr", "Error: the message has no ⬜ 9. item")) },
  { name: "tick: a fraction", args: ["tick", `#general:${TS2}`, "1.5"], fixtures: BASE, check: has("stderr", "no ⬜ 1.5. item") },
  { name: "tick: nothing to tick", args: ["tick", `#general:${TS1}`], fixtures: BASE, check: all(exits(2), has("stderr", "Error: the message has no ⬜ <n>. item")) },
  { name: "tick: the one open item", args: ["tick", `#general:${TS1}`], fixtures: ON(":white_large_square: 4. deploy\n✅ 5. done"), check: has("stdout", "  :white_check_mark: 4. deploy\n") },
  { name: "tick: all done", args: ["tick", `#general:${TS1}`], fixtures: ON("✅ 5. done"), check: has("stdout", "already ticked (5.)") },
  { name: "tick: a poll is refused", args: ["tick", `#general:${TS1}`, "1"], fixtures: ON(`${POLL}\n⬜ 1. x`), check: exits(1) },
  { name: "tick: --channel-id", args: ["tick", `#x:${TS2}`, "1", "--channel-id", "C00000001"], fixtures: BASE, check: all(exits(1), notCalled("conversations.list")) },
  { name: "tick: --as-bot", args: ["tick", `@alice:${TS2}`, "1", "--as-bot"], env: { SLACK_BOT_TOKEN: BOT }, fixtures: BOT_FX, check: has("stdout", "[as bot]") },
];
const TICKED: Case[] = [
  { name: "ticked: chat.update", args: ["tick", `#general:${TS2}`, "1"], fixtures: BASE, check: all(exits(0), bodyOf("chat.update", '"text":"[ops] status: ✅ 1. build\\n⬜ 2. test\\n✅ 3. lint"')) },
  { name: "ticked: logged as an edit", args: ["tick", `#general:${TS2}`, "2"], env: WHO, fixtures: BASE, check: (o) => expect(o.files[".config/slack-cli/sent.sqlite"]).toContain('"kind": "edit"') },
];

familyParity("parity: react", REACT.map(q));
familyParity("parity: delete's gate", DELETE.map(q));
confirmed("parity: delete, confirmed", DELETED.map(q));
familyParity("parity: schedule send's gate", SCHEDULE.map((c) => ({ ...c, env: { SLACK_QUIET_TZ: "Invalid/Zone", SLACK_HUB_ATTRIBUTION: "off", ...c.env } })));
confirmed("parity: schedule send, confirmed", SCHEDULED.map(q));
familyParity("parity: schedule ls", SCHEDULE_LS.map(q));
familyParity("parity: schedule rm's gate", SCHEDULE_RM.map(q));
confirmed("parity: schedule rm, confirmed", SCHEDULE_RMD.map(q));
familyParity("parity: doctor", DOCTOR.map(q));
familyParity("parity: reply", REPLY.map(q));
confirmed("parity: reply, confirmed", REPLIED.map(q));
familyParity("parity: edit's gate", EDIT.map(q));
confirmed("parity: edit, confirmed", EDITED.map(q));
familyParity("parity: tick's gate", TICK.map(q));
confirmed("parity: tick, confirmed", TICKED.map(q));

// On a terminal bun colours console.error red, but not process.stderr.write,
// which edit's mention warnings go through.
onATerminal("parity: edit on a terminal", [
  { name: "terminal: edit's warnings, plain and red", args: ["edit", `#general:${TS1}`, "cc @nobody"], env: { ...QUIET, SLACK_HUB_PACKAGE_ROOT: ROOT, RUSTIFY_HANDBACK_TRACE: "1" }, fixtures: BASE, check: has("stdout", "warn: ") },
]);

// ─────────────────────────────── hand-backs ───────────────────────────────

const HANDED_BACK: Route[] = [
];
handedBack("parity: the send family's states handed back", HANDED_BACK);

// reply's text from stdin, with a capital sigma among the names to compare
// its @alice with: lower-cased as JavaScript does (Final_Sigma).
familyParity("parity: reply, a capital sigma among the names", [
  stdinOnWindows({
    name: "reply: stdin, a capital sigma to compare", args: ["reply", `#general:${TS1}`, "-"], stdin: "piped reply @alice\n",
    files: scope("prefix: \"[ops]\"\n"), fixtures: { ...REPLY_FX, "users.list": { ok: true, members: [{ id: "U1", name: "ΣΑΣ" }] } },
    check: has("stdout", "Message: [ops] piped reply @alice\n"),
  }),
].map(q));

// What Slack lists for `schedule ls` in shapes the TypeScript's loop fails
// on: bun's own words (a RangeError for a time that is no date, a TypeError
// for a null message or a text that is not a string), the lines before them
// printed.
const LISTED = (v: unknown): InlineFixtures => ({ ...BASE, "chat.scheduledMessages.list": { ok: true, scheduled_messages: v } });
const ONE = { id: "Q00000001", channel_id: "C00000001", post_at: 1800000000, text: "hi\nthere" };
familyParity("parity: schedule ls, odd answers", [
  { name: "schedule ls: a list that is a text", args: ["schedule", "ls"], fixtures: LISTED("x"), check: all(exits(1), has("stderr", "Invalid Date\n")) },
  { name: "schedule ls: an empty text", args: ["schedule", "ls"], fixtures: LISTED(""), check: has("stdout", "(no scheduled messages)\n") },
  { name: "schedule ls: a number", args: ["schedule", "ls"], fixtures: LISTED(5), check: has("stderr", "number is not iterable") },
  { name: "schedule ls: true", args: ["schedule", "ls"], fixtures: LISTED(true), check: has("stderr", "true is not iterable") },
  { name: "schedule ls: an object", args: ["schedule", "ls"], fixtures: LISTED({ a: 1 }), check: has("stderr", "{} is not iterable") },
  { name: "schedule ls: an object of length 0", args: ["schedule", "ls"], fixtures: LISTED({ length: 0 }), check: has("stdout", "(no scheduled messages)\n") },
  { name: "schedule ls: one, then null", args: ["schedule", "ls"], fixtures: LISTED([ONE, null]), check: all(has("stdout", "Q00000001  2027-01-15T08:00:00.000Z  [C00000001]  hi\n"), has("stderr", "null is not an object (evaluating 'm.post_at')")) },
  { name: "schedule ls: an entry that is no object", args: ["schedule", "ls"], fixtures: LISTED([5]), check: has("stderr", "Invalid Date") },
  { name: "schedule ls: no text", args: ["schedule", "ls"], fixtures: LISTED([{ ...ONE, text: undefined }]), check: has("stderr", "undefined is not an object (evaluating 'm.text.split')") },
  { name: "schedule ls: a null text", args: ["schedule", "ls"], fixtures: LISTED([{ ...ONE, text: null }]), check: has("stderr", "null is not an object (evaluating 'm.text.split')") },
  { name: "schedule ls: a text that is a number", args: ["schedule", "ls"], fixtures: LISTED([{ ...ONE, text: 5 }]), check: has("stderr", "m.text.split is not a function.") },
  { name: "schedule ls: times that are lists and objects", args: ["schedule", "ls"], fixtures: LISTED([{ ...ONE, post_at: [1800000000] }, { ...ONE, post_at: {} }]), check: has("stderr", "Invalid Date") },
  { name: "schedule ls: ids of other types", args: ["schedule", "ls"], fixtures: LISTED([{ ...ONE, id: [1, null, 2], channel_id: { a: 1 } }, { post_at: "1800000000", text: "" }]), check: has("stdout", "1,,2  2027-01-15T08:00:00.000Z  [[object Object]]  hi\n") },
].map(q));

// An option given twice, which yargs makes an array: the TypeScript carries
// the array on, into bun's TypeError (`at.replace is not a function`,
// `prefix?.trim is not a function`) or into the request as it is
// (`channel: ["C1", "C2"]`). The binary refuses it before it would be used.
const twice = (key: string) => answers({ stderr: `Error: --${key} was given more than once\n`, exit: 1 });
nativeCases("native: the send family's options given twice", [
  { name: "twice: schedule send --at", args: ["schedule", "send", "#general", "x", "--at", AT, "--at", AT], fixtures: BASE, expect: twice("at") },
  { name: "twice: reply --prefix", args: ["reply", `#general:${TS1}`, "x", "--prefix", "a", "--prefix", "b"], fixtures: REPLY_FX, expect: twice("prefix") },
  { name: "twice: reply --to", args: ["reply", "x", "--to", LINK1, "--to", LINK1], fixtures: REPLY_FX, expect: twice("to") },
  { name: "twice: delete --channel-id", args: ["delete", `#general:${TS1}`, "--channel-id", "C1", "--channel-id", "C2"], fixtures: BASE, expect: twice("channel-id") },
  { name: "twice: edit --channel-id", args: ["edit", `#general:${TS1}`, "new", "--channel-id", "C1", "--channel-id", "C2"], fixtures: BASE, expect: twice("channel-id") },
  { name: "twice: react --channel-id", args: ["react", `#general:${TS1}`, "eyes", "--channel-id", "C1", "--channel-id", "C2"], fixtures: BASE, expect: all(twice("channel-id"), (o: Outcome) => expect(o.requests).toEqual([])) },
  { name: "twice: schedule rm --channel-id", args: ["schedule", "rm", "#general", "Q00000001", "--channel-id", "C1", "--channel-id", "C2"], fixtures: BASE, expect: twice("channel-id") },
].map((c) => ({ ...c, env: QUIET })));


// ─────────────────────────────── the corpus ───────────────────────────────

// The local zones' short names fmtPostAt prints were recorded under bun;
// this bun must still say the same.
describe("parity: the schedule gate's zone names recorded from bun", () => {
  test("rs/postat.gen.mjs --check", { timeout: 180_000 }, () => {
    const r = spawnSync(process.execPath, [join(ROOT, "rs", "postat.gen.mjs"), "--check"], { encoding: "utf8" });
    expect({ status: r.status, stderr: r.status === 0 ? "" : r.stderr }).toEqual({ status: 0, stderr: "" });
  });
});
