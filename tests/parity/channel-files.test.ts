// Parity: the channel group's writes — `channel invite`, `channel create`
// (`new`), `channel rename` (`mv`) — and the files commands: `files ls`
// (`list`), `download` and `upload` (rs/src/channel_write.rs, rs/src/files.rs),
// against ts/cli.ts.
//
// Every case runs the binary with the real package as its root and
// RUSTIFY_HANDBACK_TRACE set, so an outcome equal to the TypeScript's is the
// binary's own (a hand-back would print the trace line). The files a download
// writes are compared with everything else under HOME; the bytes an upload
// sends are in its recorded request.
//
// Most cases drop the quiet-hours clock (SLACK_QUIET_TZ=Invalid/Zone); the
// ones about it keep it, with the runner normalising its minute.
import { describe, expect } from "../harness.ts";
import { writeFileSync } from "node:fs";
import { join } from "node:path";
import { brotliCompressSync, deflateRawSync, deflateSync, gzipSync, zstdCompressSync } from "node:zlib";
import {
  caseTest, ENABLED, PROFILES_FILE, ROOT, RS_IMPL, SELF, TS_IMPL, all, dump, exits, handedBack, has, onATerminal, run, same,
  type Case, type InlineFixtures, type Outcome, type Route,
} from "./runner.ts";

const QUIET = { SLACK_QUIET_TZ: "Invalid/Zone" };
const q = (c: Case): Case => ({ ...c, env: { ...QUIET, ...c.env } });
const NATIVE_ENV = SELF ? {} : { SLACK_HUB_PACKAGE_ROOT: ROOT, RUSTIFY_HANDBACK_TRACE: "1" };

/** TypeScript and binary on one case; the binary must not hand back. */
function native(title: string, cases: Case[]): void {
  describe.skipIf(!ENABLED)(title, () => {
    for (const c of cases.map(q)) {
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
    for (const c of cases.map(q)) {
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
const called = (method: string, n = 1) => (o: Outcome) => expect(o.requests.filter((r) => r.method === method).length).toBe(n);
const notCalled = (method: string) => (o: Outcome) => expect(o.requests.some((r) => r.method === method)).toBe(false);
const bodyOf = (method: string, needle: string) => (o: Outcome) => expect(o.requests.find((r) => r.method === method)?.body ?? "").toContain(needle);
const file = (path: string, text: string) => (o: Outcome) => expect(o.files[path]).toBe(text);

/** The mock's key for a GET fixture with these params (tests/mock.ts). */
const k = (method: string, params: Record<string, string> = {}): string => {
  const parts = Object.keys(params).sort().map((p) => `${p}=${params[p]}`).join("&");
  return (parts ? `${method}__${parts}` : method).replace(/[^a-zA-Z0-9_.=&-]/g, "_");
};

// ─────────────────────────────── fixtures ───────────────────────────────

const ME = "U00000009";
const AUTH = { ok: true, team_id: "T00000001", user_id: ME, user: "me", team: "Acme", url: "https://acme.slack.com/" };
const WORLD: InlineFixtures = {
  "auth.test": AUTH,
  // Channels by name, and the IMs (yours with yourself among them): the
  // mock answers every conversations.list with this.
  "conversations.list": {
    ok: true,
    channels: [
      { id: "C00000001", name: "general" }, { id: "C00000002", name: "random" }, { id: "G00000003", name: "secret" },
      { id: "D00000001", user: "U00000001" }, { id: "D00000009", user: ME },
    ],
  },
  "users.list": {
    ok: true,
    members: [
      { id: "U00000001", name: "alice", profile: { display_name: "Alice" } }, { id: "U00000002", name: "bob" },
      { id: "U00000003", name: "gus" }, { id: "U00000004", name: "greta" }, { id: ME, name: "me" },
    ],
  },
  [k("conversations.info", { channel: "C00000001" })]: { ok: true, channel: { id: "C00000001", name: "general" } },
  [k("conversations.info", { channel: "C00000002" })]: { ok: true, channel: { id: "C00000002", name: "random" } },
  [k("conversations.info", { channel: "G00000003" })]: { ok: true, channel: { id: "G00000003", name: "secret", is_private: true } },
  [k("conversations.info", { channel: "D00000001" })]: { ok: true, channel: { id: "D00000001", is_im: true, user: "U00000001" } },
  [k("conversations.info", { channel: "D00000009" })]: { ok: true, channel: { id: "D00000009", is_im: true, user: ME } },
  [k("conversations.info", { channel: "G00000004" })]: { ok: true, channel: { id: "G00000004", is_mpim: true, name: "mpdm-alice--bob-1" } },
  [k("users.info", { user: "U00000001" })]: { ok: true, user: { id: "U00000001", name: "alice", profile: { display_name: "Alice" } } },
  [k("users.info", { user: "U00000002" })]: { ok: true, user: { id: "U00000002", name: "bob" } },
  // A single-channel guest and a multi-channel one.
  [k("users.info", { user: "U00000003" })]: { ok: true, user: { id: "U00000003", name: "gus", is_restricted: true, is_ultra_restricted: true } },
  [k("users.info", { user: "U00000004" })]: { ok: true, user: { id: "U00000004", name: "greta", is_restricted: true } },
};
const fx = (extra: InlineFixtures): InlineFixtures => ({ ...WORLD, ...extra });
/** A quiet-hours line that is always there, with its warning. */
const CLOCK = { SLACK_QUIET_TZ: "Asia/Tokyo", SLACK_QUIET_START: "0", SLACK_QUIET_END: "24" };

// ─────────────────────────────── channel invite ───────────────────────────────

// `--as-bot` (channelWriteIdentity): the bot token, no cookie; with -w, its
// workspace must be -w's (both auth.test at once, the selected one first).
const BOT = "xoxb-bot";
const BOT_AUTH = { ok: true, team_id: "T00000001", user_id: "U000000B0", user: "deploy-bot", bot_id: "B000000B0", team: "Acme", url: "https://acme.slack.com/" };
const AS_BOT_FX = fx({ "auth.test": { __byAuth: { [`Bearer ${BOT}`]: BOT_AUTH, "*": AUTH } } });
const ELSEWHERE_FX = fx({ "auth.test": { __byAuth: { [`Bearer ${BOT}`]: { ...BOT_AUTH, url: "https://other.slack.com/" }, "*": AUTH } } });
const ACME_PROFILE = { ".config/slack-cli/profiles.json": JSON.stringify({ profiles: { acme: { token: "xoxp-acme", team: "Acme", teamId: "T00000001", url: "https://acme.slack.com/", user: "me" } } }) };
const byBot = (o: Outcome) => expect(o.requests.filter((r) => r.method !== "auth.test" || r.auth === `Bearer ${BOT}`).every((r) => r.auth === `Bearer ${BOT}` && r.cookie === null)).toBe(true);
const AS_BOT: Case[] = [
  { name: "invite --as-bot: the bot's preview", args: ["channel", "invite", "#general", "@alice", "--as-bot"], env: { SLACK_BOT_TOKEN: BOT }, fixtures: AS_BOT_FX, check: all(exits(1), has("stdout", "  From:    @deploy-bot (U000000B0) — Acme [as bot]\n"), byBot) },
  { name: "invite --as-bot: no bot token", args: ["channel", "invite", "#general", "@alice", "--as-bot"], fixtures: WORLD, check: all(exits(1), has("stderr", "Error: --as-bot needs a bot token, but no xoxb- token was found."), (o) => expect(o.requests).toEqual([])) },
  { name: "invite --as-bot -w: the same workspace", args: ["channel", "invite", "#general", "@alice", "--as-bot", "-w", "acme"], env: { SLACK_BOT_TOKEN: BOT }, files: ACME_PROFILE, fixtures: AS_BOT_FX, check: all(exits(1), has("stdout", "[as bot]"), (o) => expect(o.requests.slice(0, 3).map((r) => r.auth)).toEqual(["Bearer xoxp-acme", `Bearer ${BOT}`, `Bearer ${BOT}`])) },
  { name: "invite --as-bot -w: another workspace", args: ["channel", "invite", "#general", "@alice", "--as-bot", "-w", "acme"], env: { SLACK_BOT_TOKEN: BOT }, files: ACME_PROFILE, fixtures: ELSEWHERE_FX, check: all(exits(2), has("stderr", "Error: --as-bot token belongs to a different workspace than -w; select that workspace's bot token.\n")) },
  { name: "invite --as-bot -w: the selected auth.test fails", args: ["channel", "invite", "#general", "@alice", "--as-bot", "-w", "acme"], env: { SLACK_BOT_TOKEN: BOT }, files: ACME_PROFILE, fixtures: fx({ "auth.test": { __byAuth: { [`Bearer ${BOT}`]: BOT_AUTH, "*": { ok: false, error: "invalid_auth" } } } }), check: all(exits(1), has("stderr", "Slack error on auth.test: invalid_auth\n")) },
  { name: "invite --as-bot: @bot identity", args: ["@ops", "channel", "invite", "#general", "@alice"], env: { OPS: BOT }, files: { ".config/slack-hub/settings.yml": "identities:\n  ops: {kind: bot, env: OPS}\n" }, fixtures: AS_BOT_FX, check: has("stdout", "[as bot]") },
  { name: "create --as-bot: the bot's preview", args: ["channel", "create", "ops", "--as-bot", "--invite", "@alice"], env: { SLACK_BOT_TOKEN: BOT }, fixtures: AS_BOT_FX, check: all(exits(1), has("stdout", "  From:    @deploy-bot (U000000B0) — Acme [as bot]\n"), byBot) },
  { name: "create --as-bot -w: another workspace", args: ["channel", "create", "ops", "--as-bot", "-w", "acme"], env: { SLACK_BOT_TOKEN: BOT }, files: ACME_PROFILE, fixtures: ELSEWHERE_FX, check: exits(2) },
];
const AS_BOT_SENT: Case[] = [
  { name: "invite --as-bot: invited by the bot", args: ["channel", "invite", "#general", "@alice", "--as-bot"], env: { SLACK_BOT_TOKEN: BOT }, fixtures: AS_BOT_FX, check: all(exits(0), (o) => expect(o.requests.find((r) => r.method === "conversations.invite")?.auth).toBe(`Bearer ${BOT}`)) },
  { name: "create --as-bot: created and invited by the bot", args: ["channel", "create", "ops", "--as-bot", "--invite", "@alice"], env: { SLACK_BOT_TOKEN: BOT }, fixtures: AS_BOT_FX, check: all(exits(0), byBot) },
];

const INVITE: Case[] = [
  { name: "invite: the preview", args: ["channel", "invite", "#general", "@alice", "U00000002"], fixtures: WORLD, check: all(exits(1), has("stdout", "  channel: #general (C00000001)\n  users:   U00000001, U00000002\n"), has("stdout", "  From:    @me (U00000009) — Acme"), notCalled("conversations.invite")) },
  { name: "invite: a channel id, labelled from conversations.info", args: ["ch", "invite", "C00000002", "W0ABC"], fixtures: WORLD, check: has("stdout", "  channel: #random (C00000002)") },
  { name: "invite: a DM, labelled with the person", args: ["channels", "invite", "@alice", "U00000002"], fixtures: WORLD, check: has("stdout", "  channel: @alice (D00000001)") },
  { name: "invite: #C… is looked up", args: ["channel", "invite", "#G00000003", "@bob"], fixtures: WORLD, check: has("stdout", "#secret (G00000003)") },
  { name: "invite: a wrong code", args: ["channel", "invite", "#general", "@alice", "--code", "abcd"], fixtures: WORLD, check: has("stderr", "Code mismatch (got abcd, expected ") },
  { name: "invite: an empty code is a wrong one", args: ["channel", "invite", "#general", "@alice", "--code="], fixtures: WORLD, check: has("stderr", "Code mismatch (got , expected ") },
  { name: "invite: --code given twice", args: ["channel", "invite", "#general", "@alice", "--code", "a", "--code", "b"], fixtures: WORLD, check: has("stderr", "Code mismatch (got a,b, expected ") },
  { name: "invite: auth.test fails", args: ["channel", "invite", "#general", "@alice"], fixtures: fx({ "auth.test": { __sequence: [AUTH, { ok: false, error: "invalid_auth" }] } }), check: has("stdout", "(unknown — auth.test failed)") },
  { name: "invite: the clock line, in quiet hours", args: ["channel", "invite", "#general", "U00000002"], env: CLOCK, fixtures: WORLD, check: has("stdout", "⚠ QUIET HOURS") },
  { name: "invite: an unknown channel", args: ["channel", "invite", "#nope", "@alice"], fixtures: WORLD, check: all(exits(1), has("stderr", "channel not found: #nope")) },
  { name: "invite: an unknown person", args: ["channel", "invite", "#general", "@zed"], fixtures: WORLD, check: all(exits(1), has("stderr", "User not found: @zed")) },
  { name: "invite: a name without @", args: ["channel", "invite", "#general", "bob"], fixtures: WORLD, check: has("stderr", "Expected @user or a user ID, got: bob") },
  { name: "invite: a target that is no channel", args: ["channel", "invite", "general", "@bob"], fixtures: WORLD, check: has("stderr", "Target must start with # or @") },
  { name: "invite: Slack refuses the lookup", args: ["channel", "invite", "#general", "@bob"], fixtures: fx({ "conversations.list": { ok: false, error: "missing_scope" } }), check: has("stderr", "Error: token lacks the the required scope") },
];
const INVITE_SENT: Case[] = [
  { name: "invite: sent", args: ["channel", "invite", "#general", "@alice", "U00000002"], fixtures: WORLD, check: all(exits(0), has("stdout", "✓ Invited 2 to #general (C00000001)"), bodyOf("conversations.invite", '{"channel":"C00000001","users":"U00000001,U00000002"}')) },
  { name: "invite: already there is no failure", args: ["channel", "invite", "#general", "@alice"], fixtures: fx({ "conversations.invite": { ok: false, error: "already_in_channel" } }), check: all(exits(0), has("stdout", "✓ Invited 1")) },
  { name: "invite: not in the channel", args: ["channel", "invite", "#general", "@alice"], fixtures: fx({ "conversations.invite": { ok: false, error: "not_in_channel" } }), check: all(exits(1), has("stderr", "✗ invite failed: Slack error on conversations.invite: not_in_channel\n  The inviter must be a member")) },
  { name: "invite: a missing scope", args: ["channel", "invite", "#general", "@alice"], fixtures: fx({ "conversations.invite": { ok: false, error: "missing_scope" } }), check: has("stderr", "✗ invite failed: Error: token lacks the the required scope (needed for conversations.invite)") },
  { name: "invite: the channel is gone", args: ["channel", "invite", "C00000001", "@alice"], fixtures: fx({ "conversations.invite": { ok: false, error: "channel_not_found" } }), check: has("stderr", "✗ invite failed: Error: channel not found") },
  { name: "invite: an answer that is not JSON", args: ["channel", "invite", "#general", "@alice"], fixtures: fx({ "conversations.invite": { __raw: "<html>" } }), check: has("stderr", "the answer (HTTP 200) is not JSON") },
  { name: "invite: rate limited, with no time to wait", args: ["channel", "invite", "#general", "@alice"], env: { SLACK_RATELIMIT_WAIT_SEC: "0" }, fixtures: fx({ "conversations.invite": { __status: 429, __retryAfter: 3, ok: false } }), check: has("stderr", "✗ invite failed: Slack rate limited on conversations.invite — retry after 3s") },
  { name: "invite: to your DM with yourself", args: ["channel", "invite", "@me", "@bob"], fixtures: WORLD, check: has("stdout", "✓ Invited 1 to @me (D00000009)") },
];

// ─────────────────────────────── channel create ───────────────────────────────

const CREATE: Case[] = [
  { name: "create: the preview", args: ["channel", "create", "Dev-Team"], fixtures: WORLD, check: all(exits(1), has("stdout", "  name:    #dev-team\n  private: false\n"), noRequestsBut("auth.test")) },
  { name: "create (new): private, with invites", args: ["channel", "new", "#Ops", "--private", "--invite", "@alice", "--invite", "U00000002"], fixtures: WORLD, check: has("stdout", "  name:    🔒 ops\n  private: true\n  invite:  @alice, U00000002\n") },
  { name: "create: empty invites dropped", args: ["ch", "create", "x", "--invite", "", "--invite", "@bob"], fixtures: WORLD, check: has("stdout", "  invite:  @bob\n") },
  { name: "create: a name lower-cased past ASCII", args: ["channel", "create", "ÜBER-Team"], fixtures: WORLD, check: has("stdout", "#über-team") },
  { name: "create: a wrong code", args: ["channel", "create", "x", "--code=0000"], fixtures: WORLD, check: has("stderr", "Code mismatch (got 0000") },
  { name: "create: the clock line", args: ["channel", "create", "x"], env: CLOCK, fixtures: WORLD, check: has("stdout", "🕐 <now> (Asia/Tokyo, sender") },
];
const CREATE_SENT: Case[] = [
  { name: "create: created", args: ["channel", "create", "Dev"], fixtures: WORLD, check: all(exits(0), has("stdout", "✓ Created #new-channel  (C00000042)"), bodyOf("conversations.create", '{"name":"dev","is_private":false}')) },
  { name: "create: private, with invites and guests", args: ["channel", "create", "ops", "--private", "--invite", "@alice", "--invite", "U00000003", "--invite", "@greta", "--invite", "U00000002"], fixtures: WORLD, check: all(has("stdout", "✓ Created 🔒 new-channel"), has("stderr", "⚠ U00000003 is a single-channel guest"), has("stderr", "⚠ U00000004 is a multi-channel guest"), has("stdout", "✓ Invited 4 members"), bodyOf("conversations.invite", '"users":"U00000001,U00000003,U00000004,U00000002"')) },
  { name: "create: one invite", args: ["channel", "create", "ops", "--invite", "W0000001"], fixtures: WORLD, check: has("stdout", "✓ Invited 1 member\n") },
  { name: "create: an invite that does not resolve", args: ["channel", "create", "ops", "--invite", "@zed", "--invite", "bob", "--invite", "@alice"], fixtures: WORLD, check: all(exits(0), has("stderr", "  ! could not resolve @zed: User not found"), has("stderr", "  ! could not resolve bob: Expected @user"), has("stdout", "✓ Invited 1 member")) },
  { name: "create: nobody to invite after all", args: ["channel", "create", "ops", "--invite", "@zed"], fixtures: WORLD, check: notCalled("conversations.invite") },
  { name: "create: the invite fails", args: ["channel", "create", "ops", "--invite", "@alice"], fixtures: fx({ "conversations.invite": { ok: false, error: "cant_invite" } }), check: all(exits(0), has("stderr", "  ! invite failed: Slack error on conversations.invite: cant_invite")) },
  { name: "create: a guest lookup that fails says nothing", args: ["channel", "create", "ops", "--invite", "U00000077"], fixtures: WORLD, check: has("stdout", "✓ Invited 1 member") },
  { name: "create: name taken", args: ["channel", "create", "general"], fixtures: fx({ "conversations.create": { ok: false, error: "name_taken" } }), check: all(exits(1), has("stderr", "Slack error on conversations.create: name_taken")) },
  { name: "create: an answer without the channel", args: ["channel", "create", "Bare", "--invite", "@bob"], fixtures: fx({ "conversations.create": { ok: true } }), check: all(has("stdout", "✓ Created #bare  ()"), bodyOf("conversations.invite", '{"channel":"","users":"U00000002"}')) },
  { name: "create: an id that is a number", args: ["channel", "create", "n", "--invite", "@bob"], fixtures: fx({ "conversations.create": { ok: true, channel: { id: 5, name: null } } }), check: all(has("stdout", "✓ Created #n  (5)"), bodyOf("conversations.invite", '{"channel":5,')) },
];

// ─────────────────────────────── channel rename ───────────────────────────────

const RENAME: Case[] = [
  { name: "rename: the preview, a bare name", args: ["channel", "rename", "general", "New-Name"], fixtures: WORLD, check: all(exits(1), has("stdout", "  channel: C00000001\n  from:    #general\n  to:      #new-name\n")) },
  { name: "rename (mv): a channel id", args: ["ch", "mv", "C00000002", "#Renamed"], fixtures: WORLD, check: has("stdout", "  from:    #random\n  to:      #renamed\n") },
  { name: "rename: a permalink", args: ["channel", "rename", "https://acme.slack.com/archives/C00000002/p1700000000000100", "x"], fixtures: WORLD, check: has("stdout", "  channel: C00000002") },
  { name: "rename: --dry-run", args: ["channel", "rename", "#general", "Next", "--dry-run"], fixtures: WORLD, check: all(exits(0), has("stdout", "#general -> #next  (C00000001)\n(dry run — conversations.rename not called)\n"), notCalled("auth.test")) },
  { name: "rename: a DM by handle", args: ["channel", "rename", "@alice", "x"], fixtures: WORLD, check: all(exits(1), has("stderr", "Error: @alice is a DM — only channels can be renamed."), noRequests) },
  { name: "rename: a DM by id", args: ["channel", "rename", "D00000001", "x"], fixtures: WORLD, check: all(exits(1), has("stderr", "Error: D00000001 is a DM — only channels can be renamed.")) },
  { name: "rename: a group DM", args: ["channel", "rename", "G00000004", "x"], fixtures: WORLD, check: has("stderr", "Error: G00000004 is a DM") },
  { name: "rename: an unknown channel", args: ["channel", "rename", "nope", "x"], fixtures: WORLD, check: all(exits(1), has("stderr", "Error: could not resolve channel nope: channel not found: #nope")) },
  { name: "rename: conversations.info cannot find it", args: ["channel", "rename", "C00000005", "x"], fixtures: fx({ [k("conversations.info", { channel: "C00000005" })]: { ok: false, error: "channel_not_found" } }), check: all(exits(1), has("stderr", "Error: could not resolve channel C00000005: channel not found (or not visible to this token).")) },
  { name: "rename: conversations.info refused, the name as typed", args: ["channel", "rename", "#random", "x"], fixtures: fx({ [k("conversations.info", { channel: "C00000002" })]: { ok: false, error: "missing_scope" } }), check: has("stdout", "  from:    #random") },
  { name: "rename: conversations.info without a name", args: ["channel", "rename", "C00000002", "x", "--dry-run"], fixtures: fx({ [k("conversations.info", { channel: "C00000002" })]: { ok: true, channel: { name: 7 } } }), check: has("stdout", "#C00000002 -> #x") },
  { name: "rename: a wrong code", args: ["channel", "rename", "general", "x", "--code", "beef"], fixtures: WORLD, check: has("stderr", "Code mismatch (got beef") },
  { name: "rename: the clock line", args: ["channel", "rename", "general", "x"], env: CLOCK, fixtures: WORLD, check: has("stdout", "🕐 <now>") },
];
const renameRefused = (error: string, needle: string): Case => ({
  name: `rename: refused, ${error}`, args: ["channel", "rename", "general", "Taken"], fixtures: fx({ "conversations.rename": { ok: false, error } }), check: all(exits(1), has("stderr", needle)),
});
const RENAME_SENT: Case[] = [
  { name: "rename: renamed", args: ["channel", "rename", "general", "Fresh"], fixtures: WORLD, check: all(exits(0), has("stdout", "✓ Renamed #general -> #fresh  (C00000001)"), bodyOf("conversations.rename", '{"channel":"C00000001","name":"fresh"}')) },
  { name: "rename: an answer without the channel", args: ["channel", "rename", "general", "y"], fixtures: fx({ "conversations.rename": { ok: true } }), check: has("stdout", "✓ Renamed #general -> #y  (C00000001)") },
  renameRefused("name_taken", "Error: a channel named #taken already exists."),
  renameRefused("invalid_name", 'Error: "taken" is not a valid channel name'),
  renameRefused("invalid_name_specials", "contains characters Slack doesn't allow"),
  renameRefused("invalid_name_maxlength", "is too long (max 80 chars)"),
  renameRefused("invalid_name_required", "the new channel name can't be empty"),
  renameRefused("not_authorized", "this token isn't allowed to rename #general"),
  renameRefused("not_in_channel", "this token isn't a member of #general — join it first."),
  renameRefused("is_archived", "Error: #general is archived"),
  renameRefused("missing_scope", "channels:manage (or groups:write for a private channel)"),
  renameRefused("channel_not_found", "Error: channel not found — check the target."),
  renameRefused("something_else", "Slack error on conversations.rename: something_else"),
];

// ─────────────────────────────── files ls ───────────────────────────────

const FILES = [
  { id: "F00000001", name: "report.pdf", filetype: "pdf", size: 1536, user: "U00000001", created: 1700000000, permalink: "https://acme.slack.com/files/U00000001/F00000001/report.pdf" },
  { id: "F00000002", title: "Only a title", filetype: "markdown", size: 5242880 },
  { id: "F00000003", filetype: "png", size: "12" },
  { id: "F00000004", name: "日本語😀.txt", size: 1023, name_extra: null },
  { id: 5, name: 6, title: "t", size: 1.0, created: 1e21 },
  { name: null, title: null, size: -3 },
  null, "str", [1],
];
const listPage = (n: number, files: unknown[], pages: unknown, extra: Record<string, string> = {}) => ({
  [k("files.list", { count: "200", page: String(n), ...extra })]: { ok: true, files, paging: { count: 200, total: 9, page: n, pages } },
});
const FILES_FX: InlineFixtures = { ...WORLD, ...listPage(1, FILES, 1) };
const PAGED: InlineFixtures = { ...WORLD, ...listPage(1, FILES.slice(0, 2), 3), ...listPage(2, FILES.slice(2, 4), 3), ...listPage(3, FILES.slice(4), 3) };

const FILES_LS: Case[] = [
  { name: "files ls", args: ["files", "ls"], fixtures: FILES_FX, check: all(exits(0), has("stdout", "F00000001  pdf         1.5 KB  report.pdf\n"), has("stdout", "F00000002  markdown     5.0 MB  Only a title\n")) },
  { name: "files list --json", args: ["files", "list", "--json"], fixtures: FILES_FX, check: has("stdout", '{"id":"F00000001","name":"report.pdf","filetype":"pdf","size":1536,"user":"U00000001","created":1700000000,') },
  { name: "files ls --format jsonl", args: ["files", "ls", "--format", "jsonl"], fixtures: FILES_FX, check: has("stdout", '{"id":null,"name":null,"filetype":null,"size":null,"user":null,"created":null,"permalink":null}') },
  { name: "files ls --format=text --json: --json wins", args: ["files", "ls", "--format=text", "--json"], fixtures: FILES_FX },
  { name: "files ls: every page", args: ["files", "ls"], fixtures: PAGED, check: called("files.list", 3) },
  { name: "files ls -l 3: stops once it has them", args: ["files", "ls", "-l", "3"], fixtures: PAGED, check: called("files.list", 2) },
  { name: "files ls --limit 1.5", args: ["files", "ls", "--limit", "1.5"], fixtures: PAGED, check: called("files.list", 1) },
  { name: "files ls -l -1: all but the last", args: ["files", "ls", "-l", "-1"], fixtures: FILES_FX },
  { name: "files ls -l 0", args: ["files", "ls", "-l", "0"], fixtures: FILES_FX, check: (o) => expect(o.stdout).toBe("") },
  { name: "files ls: the filters, in filesList's order", args: ["files", "ls", "-u", "U00000001", "--type", "images,pdfs", "-c", "#general"], fixtures: { ...WORLD, ...listPage(1, FILES.slice(0, 1), 1, { types: "images,pdfs", channel: "C00000001", user: "U00000001" }) }, check: has("stdout", "report.pdf") },
  { name: "files ls -c @alice: a DM", args: ["files", "ls", "-c", "@alice", "-t", "all"], fixtures: { ...WORLD, ...listPage(1, FILES.slice(1, 2), 1, { types: "all", channel: "D00000001" }) }, check: has("stdout", "Only a title") },
  { name: "files ls -c #nope", args: ["files", "ls", "-c", "#nope"], fixtures: FILES_FX, check: all(exits(1), has("stderr", "channel not found: #nope")) },
  { name: "files ls --type '': no filter", args: ["files", "ls", "--type", ""], fixtures: FILES_FX },
  { name: "files ls: Slack's error", args: ["files", "ls"], fixtures: { "files.list": { ok: false, error: "missing_scope" } }, check: all(exits(1), has("stderr", "Slack error on files.list?count=200&page=1: missing_scope")) },
  { name: "files ls: no paging, no files", args: ["files", "ls"], fixtures: { "files.list": { ok: true } }, check: called("files.list", 1) },
  { name: "files ls: pages as a string", args: ["files", "ls"], fixtures: { "files.list": { ok: true, files: FILES.slice(0, 1), paging: { pages: "2" } } }, check: called("files.list", 2) },
  { name: "files ls: pages not a number", args: ["files", "ls"], fixtures: { "files.list": { ok: true, files: FILES.slice(0, 1), paging: { pages: "many" } } }, check: called("files.list", 1) },
  { name: "files ls: files not a list", args: ["files", "ls"], fixtures: { "files.list": { ok: true, files: "x", paging: null } } },
  // Given twice: the array, as the query writes it ("a,b"), or failing in parseSlackPermalink.
  { name: "files ls --type a --type b", args: ["files", "ls", "--type", "a", "--type", "b"], fixtures: { ...WORLD, ...listPage(1, FILES.slice(0, 1), 1, { types: "a,b" }) }, check: has("stdout", "report.pdf") },
  { name: "files ls -u a -u b", args: ["files", "ls", "-u", "U00000001", "-u", "U00000002"], fixtures: { ...WORLD, ...listPage(1, FILES.slice(0, 1), 1, { user: "U00000001,U00000002" }) } },
  { name: "files ls -c a -c b", args: ["files", "ls", "-c", "#general", "-c", "#random"], fixtures: FILES_FX, check: all(exits(1), noRequests) },
  { name: "files ls -l 1 -l 2: one page, nothing shown", args: ["files", "ls", "-l", "1", "-l", "2"], fixtures: PAGED, check: all(called("files.list", 1), (o) => expect(o.stdout).toBe("")) },
  { name: "files ls: numbers as JSON.stringify writes them", args: ["files", "ls", "--json"], fixtures: { "files.list": { __raw: '{"ok":true,"files":[{"id":"F1","size":1.0,"created":12345678901234567890,"2":"x","user":-0}]}' } }, check: has("stdout", '"size":1,') },
];

// ─────────────────────────────── download ───────────────────────────────

const DL = "files-pri/T00000001-F00000001/download/report.txt";
const fileInfo = (id: string, file: Record<string, unknown>): InlineFixtures => ({ [k("files.info", { file: id })]: { ok: true, file } });
const REPORT = fileInfo("F00000001", { id: "F00000001", name: "report.txt", url_private_download: `{mock}/${DL}`, url_private: "{mock}/files-pri/T00000001-F00000001/report.txt" });
const DL_FX: InlineFixtures = { ...REPORT, [k(DL)]: { __raw: "hello, file\n" } };
const PNG = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0xff, 0xfe, 0x80, 0x7f]).toString("base64");
const dlWith = (file: Record<string, unknown>, answer: unknown = { __raw: "x" }, id = "F00000002"): InlineFixtures => ({
  ...fileInfo(id, { id, url_private_download: "{mock}/dl/x", ...file }), [k("dl/x")]: answer,
});

const DOWNLOAD: Case[] = [
  { name: "download F…: to its own name", args: ["download", "F00000001"], fixtures: DL_FX, check: all(exits(0), has("stdout", "✓ Downloaded report.txt (12 B) → report.txt\n"), file("work/report.txt", "hello, file\n")) },
  { name: "download F… <file>", args: ["download", "F00000001", "out.bin"], fixtures: DL_FX, check: file("work/out.bin", "hello, file\n") },
  { name: "download F… <dir>", args: ["download", "F00000001", "sub"], files: { "work/sub/": "" }, fixtures: DL_FX, check: has("stdout", "→ sub/report.txt") },
  { name: "download F… <dir/>, as path.join writes it", args: ["download", "F00000001", "./sub//"], files: { "work/sub/": "" }, fixtures: DL_FX, check: has("stdout", "→ sub/report.txt") },
  { name: "download F… <absolute dir>", args: ["download", "F00000001", "{home}/abs/../abs"], files: { "abs/": "" }, fixtures: DL_FX, check: has("stdout", "→ <tmp>/home/abs/report.txt") },
  { name: "download F… over a file there", args: ["download", "F00000001", "old.txt"], files: { "work/old.txt": "old contents, longer than the new" }, fixtures: DL_FX, check: file("work/old.txt", "hello, file\n") },
  { name: "download <permalink>", args: ["download", "https://acme.slack.com/files/U00000001/F00000001/report.txt"], fixtures: DL_FX, check: called("files.info") },
  { name: "download f… (any case)", args: ["download", "f00000001"], fixtures: { ...DL_FX, ...fileInfo("f00000001", { name: "lower.txt", url_private: `{mock}/${DL}` }) }, check: file("work/lower.txt", "hello, file\n") },
  { name: "download: not a file ref", args: ["download", "nope"], fixtures: DL_FX, check: all(exits(1), has("stderr", "Not a file ID or file permalink: nope\nExpected F… or https://<ws>.slack.com/files/<UID>/<FID>/<name>"), noRequests) },
  { name: "download: files.info refuses", args: ["download", "F00000009"], fixtures: { [k("files.info", { file: "F00000009" })]: { ok: false, error: "file_not_found" } }, check: all(exits(1), has("stderr", "Slack error on files.info?file=F00000009: file_not_found")) },
  { name: "download: no URL", args: ["download", "F00000002"], fixtures: fileInfo("F00000002", { name: "x" }), check: all(exits(1), has("stderr", "files.info returned no download URL for F00000002")) },
  { name: "download: url_private when there is no download URL", args: ["download", "F00000002"], fixtures: { ...fileInfo("F00000002", { title: "From the title", url_private: "{mock}/dl/x" }), [k("dl/x")]: { __raw: "p" } }, check: has("stdout", "✓ Downloaded From the title (1 B)") },
  { name: "download: an empty download URL wins over url_private", args: ["download", "F00000002"], fixtures: fileInfo("F00000002", { url_private_download: "", url_private: "{mock}/dl/x" }), check: has("stderr", "no download URL") },
  { name: "download: no name, no title: the id", args: ["download", "F00000002"], fixtures: dlWith({ name: 5 }), check: file("work/F00000002", "x") },
  { name: "download: bytes that are not text", args: ["download", "F00000002", "img.png"], fixtures: dlWith({ name: "img.png" }, { __rawBase64: PNG }), check: all(has("stdout", "(13 B)"), file("work/img.png", `base64:${PNG}`)) },
  { name: "download: KB", args: ["download", "F00000002"], fixtures: dlWith({ name: "k.txt" }, { __raw: "y".repeat(2600) }), check: has("stdout", "(2.5 KB)") },
  { name: "download: an empty file", args: ["download", "F00000002"], fixtures: dlWith({ name: "e.txt" }, { __raw: "" }), check: all(has("stdout", "(0 B)"), file("work/e.txt", "")) },
  { name: "download: a name with a directory in it, into a directory", args: ["download", "F00000002", "sub"], files: { "work/sub/": "" }, fixtures: dlWith({ name: "a/b/c.txt" }), check: has("stdout", "✓ Downloaded a/b/c.txt (1 B) → sub/c.txt") },
  { name: "download: a name that climbs out of the working directory", args: ["download", "F00000002"], fixtures: dlWith({ name: "../escaped.txt" }), check: file("escaped.txt", "x") },
  { name: "download: the token and the cookie go along", args: ["download", "F00000001"], env: { SLACK_COOKIE: "xoxd-fake" }, fixtures: DL_FX, check: (o) => expect(o.requests.at(-1)).toMatchObject({ auth: "Bearer xoxp-fake", cookie: "d=xoxd-fake" }) },
  { name: "download: 404", args: ["download", "F00000002"], fixtures: dlWith({}, { __status: 404, error: "nope" }), check: all(exits(1), has("stderr", "Download failed: HTTP 404 Not Found")) },
  { name: "download: a reason phrase of the server's own", args: ["download", "F00000002"], fixtures: dlWith({}, { __status: 403, __statusText: "Go Away Now" }), check: has("stderr", "Download failed: HTTP 403 Go Away Now") },
  { name: "download: 418, as node spells it", args: ["download", "F00000002"], fixtures: dlWith({}, { __status: 418 }), check: has("stderr", "Download failed: HTTP 418 I'm a Teapot") },
  // (bun's node:http server sends the phrase "HM" for it)
  { name: "download: a status with no standard phrase", args: ["download", "F00000002"], fixtures: dlWith({}, { __status: 599 }), check: has("stderr", "Download failed: HTTP 599 ") },
  { name: "download: 304 without a Location", args: ["download", "F00000002"], fixtures: dlWith({}, { __status: 304 }), check: has("stderr", "Download failed: HTTP 304 Not Modified") },
  { name: "download: 201 is ok", args: ["download", "F00000002"], fixtures: dlWith({ name: "c.txt" }, { __status: 201, __raw: "made" }), check: file("work/c.txt", "made") },
  { name: "download: no answer", args: ["download", "F00000002"], fixtures: fileInfo("F00000002", { url_private: "http://127.0.0.1:1/x" }), check: all(exits(1), has("stderr", "Slack request failed on the download: no answer from http://127.0.0.1:1")) },
  { name: "download: a URL that is none", args: ["download", "F00000002"], fixtures: fileInfo("F00000002", { url_private: "not a url" }), check: has("stderr", "Slack request failed on the download: no answer from not a url") },
  // What fetch decodes, decoded here too.
  { name: "download: a gzip-encoded body", args: ["download", "F00000002"], fixtures: dlWith({ name: "g.txt" }, { __rawBase64: gzipSync("zipped").toString("base64"), __headers: { "content-encoding": "gzip" } }), check: file("work/g.txt", "zipped") },
  { name: "download: a deflate-encoded body", args: ["download", "F00000002"], fixtures: dlWith({ name: "d.txt" }, { __rawBase64: deflateSync("deflated").toString("base64"), __headers: { "content-encoding": "deflate" } }), check: file("work/d.txt", "deflated") },
  { name: "download: a raw deflate body", args: ["download", "F00000002"], fixtures: dlWith({ name: "d.txt" }, { __rawBase64: deflateRawSync("raw deflated").toString("base64"), __headers: { "content-encoding": "deflate" } }) },
  { name: "download: a br-encoded body", args: ["download", "F00000002"], fixtures: dlWith({ name: "b.txt" }, { __rawBase64: brotliCompressSync("brotli").toString("base64"), __headers: { "content-encoding": "br" } }), check: file("work/b.txt", "brotli") },
  { name: "download: a zstd-encoded body", args: ["download", "F00000002"], fixtures: dlWith({ name: "z.txt" }, { __rawBase64: zstdCompressSync("zstd").toString("base64"), __headers: { "content-encoding": "zstd" } }) },
  { name: "download: two codings, left as they came", args: ["download", "F00000002"], fixtures: dlWith({ name: "gb.txt" }, { __rawBase64: brotliCompressSync(gzipSync("both")).toString("base64"), __headers: { "content-encoding": "gzip, br" } }) },
  { name: "download: identity beside gzip, any case", args: ["download", "F00000002"], fixtures: dlWith({ name: "gi.txt" }, { __rawBase64: gzipSync("gi").toString("base64"), __headers: { "content-encoding": "Identity, GZIP" } }), check: file("work/gi.txt", "gi") },
  { name: "download: an empty gzip body", args: ["download", "F00000002"], fixtures: dlWith({ name: "e.txt" }, { __raw: "", __headers: { "content-encoding": "gzip" } }) },
  { name: "download: a br body that is not br", args: ["download", "F00000002"], fixtures: dlWith({ name: "n.txt" }, { __raw: "not br", __headers: { "content-encoding": "br" } }), check: exits(1) },
  { name: "download: an encoding fetch does not know", args: ["download", "F00000002"], fixtures: dlWith({ name: "u.txt" }, { __raw: "plain", __headers: { "content-encoding": "x-unknown" } }) },
  { name: "download: a gzip body that is not gzip", args: ["download", "F00000002"], fixtures: dlWith({ name: "n.txt" }, { __raw: "not gzip", __headers: { "content-encoding": "gzip" } }), check: exits(1) },
  { name: "download: a zstd body that is not zstd", args: ["download", "F00000002"], fixtures: dlWith({ name: "n.txt" }, { __raw: "not zstd", __headers: { "content-encoding": "zstd" } }), check: exits(1) },
  // What writeFileSync throws, in node:fs's words.
  { name: "download into a directory that is not there", args: ["download", "F00000001", "missing/x.txt"], fixtures: DL_FX, check: exits(1) },
  { name: "download: a path past a file", args: ["download", "F00000001", "a.txt/x"], files: { "work/a.txt": "" }, fixtures: DL_FX, check: exits(1) },
  { name: "download: a path with a space and past ASCII", args: ["download", "F00000002"], fixtures: { ...fileInfo("F00000002", { name: "s.txt", url_private: "{mock}/dl/a b/ü.txt?x=1 2" }), [k("dl/a%20b/%C3%BC.txt", { x: "1 2" })]: { __raw: "spaced" } }, check: file("work/s.txt", "spaced") },
];

// ─────────────────────────────── upload ───────────────────────────────

const TXT = { "work/a.txt": "hello", "work/docs/b.md": "# b\n", "work/empty.txt": "" };
const BIN = (home: string) => writeFileSync(join(home, "work", "img.bin"), Buffer.from(PNG, "base64"));
const SLOT = "{mock}/api/upload-slot";
const urlFx = (answer: unknown): InlineFixtures => fx({ "files.getUploadURLExternal": answer });

const UPLOAD: Case[] = [
  { name: "upload: the preview", args: ["upload", "#general", "a.txt"], files: TXT, fixtures: WORLD, check: all(exits(1), has("stdout", "--- Uploading file ---------------------------\n  From:  @me (U00000009) — Acme\n  To:    #general\n  File:  a.txt\n  Title: a.txt\n  Size:  5 B\n"), notCalled("files.getUploadURLExternal")) },
  { name: "upload: a batch", args: ["upload", "#general", "a.txt", "docs/b.md", "empty.txt", "--title", "ignored"], files: TXT, fixtures: WORLD, check: has("stdout", "--- Uploading 3 files ------------------------\n  From:  @me (U00000009) — Acme\n  To:    #general\n    a.txt  (5 B)\n    b.md  (4 B)\n    empty.txt  (0 B)\n") },
  { name: "upload: a title", args: ["upload", "#general", "docs/b.md", "--title", "The B"], files: TXT, fixtures: WORLD, check: has("stdout", "  Title: The B\n") },
  { name: "upload: into a thread", args: ["upload", "#general:1700000000.000100", "a.txt"], files: TXT, fixtures: WORLD, check: has("stdout", "  To:    #general (thread 1700000000.000100)") },
  { name: "upload: a permalink's thread", args: ["upload", "https://acme.slack.com/archives/C00000002/p1700000000000100?thread_ts=1699999999.000001", "a.txt"], files: TXT, fixtures: WORLD, check: has("stdout", "  To:    C00000002 (thread 1699999999.000001)") },
  { name: "upload: an ISO thread ts", args: ["upload", "#general:2023-11-14T22:13:20.000100", "a.txt"], files: TXT, fixtures: WORLD, check: has("stdout", "(thread 1700000000.000100)") },
  { name: "upload: an ISO ts without its fraction", args: ["upload", "#general:2023-11-14T22:13:20Z", "a.txt"], files: TXT, fixtures: WORLD, check: exits(1) },
  { name: "upload: --channel-id skips the lookup", args: ["upload", "#whatever", "a.txt", "--channel-id", "C00000002"], files: TXT, fixtures: WORLD, check: notCalled("conversations.list") },
  { name: "upload: to yourself", args: ["upload", "@me", "a.txt"], files: TXT, fixtures: WORLD, check: has("stderr", 'Warning: "@me" is a DM to yourself — Slack will NOT notify you of your own upload.') },
  // Given twice: the array the TypeScript carries on with.
  { name: "upload --title twice", args: ["upload", "#general", "a.txt", "--title", "a", "--title", "b"], files: TXT, fixtures: WORLD, check: has("stdout", "  Title: a,b\n") },
  { name: "upload --channel-id twice", args: ["upload", "#general", "a.txt", "--channel-id", "C1", "--channel-id", "C2"], files: TXT, fixtures: WORLD, check: exits(1) },
  { name: "upload --channel-id twice, without an identity", args: ["upload", "#general", "a.txt", "--channel-id", "C1", "--channel-id", "C2"], files: TXT, fixtures: { ...WORLD, "auth.test": { ok: false, error: "invalid_auth" } } },
  { name: "upload: a directory, its size as stat gives it", args: ["upload", "#general", "docs"], files: TXT, fixtures: WORLD, check: has("stdout", "  File:  docs\n") },
  { name: "upload: an alias", args: ["upload", "standup", "a.txt"], files: { ...TXT, "work/.slack-hub/settings.yml": 'subscriptions:\n  standup: { channel: C00000001, thread_ts: "1700000000.000100" }\n' }, fixtures: WORLD, check: has("stdout", "  To:    C00000001 (thread 1700000000.000100)") },
  { name: "upload: a file that is not there", args: ["upload", "#general", "nope.txt"], files: TXT, fixtures: WORLD, check: all(exits(1), has("stderr", "Error: file not found: nope.txt"), noRequests) },
  { name: "upload: the second file is not there", args: ["upload", "#general", "a.txt", "gone.md", "also-gone"], files: TXT, fixtures: WORLD, check: has("stderr", "Error: file not found: gone.md\n") },
  { name: "upload: a comment whose URL runs into text", args: ["upload", "#general", "a.txt", "--comment", "see https://x.example/内容"], files: TXT, fixtures: WORLD, check: all(exits(1), has("stderr", "Ambiguous URL boundary"), noRequests) },
  { name: "upload: --allow-url-adjacent warns", args: ["upload", "#general", "a.txt", "--comment", "see https://x.example/内容", "--allow-url-adjacent"], files: TXT, fixtures: WORLD, check: has("stderr", "⚠ Warning: Ambiguous URL boundary") },
  { name: "upload: a URL ending in punctuation", args: ["upload", "#general", "nope.txt", "--comment", "at https://x.example/a."], files: TXT, fixtures: WORLD, check: has("stderr", "⚠ URL ends in punctuation") },
  { name: "upload: an empty comment is none", args: ["upload", "#general", "a.txt", "--comment", ""], files: TXT, fixtures: WORLD },
  { name: "upload: --as-bot without a bot token", args: ["upload", "#general", "a.txt", "--as-bot"], files: TXT, fixtures: WORLD, check: all(exits(1), has("stderr", "Error: --as-bot needs a bot token (SLACK_BOT_TOKEN)"), noRequests) },
  { name: "upload: --as-bot", args: ["upload", "#general", "a.txt", "--as-bot"], env: { SLACK_BOT_TOKEN: "xoxb-fake-bot" }, files: TXT, fixtures: fx({ "auth.test": { __byAuth: { "Bearer xoxb-fake-bot": { ok: true, user_id: "U0000000B", user: "bot", bot_id: "B1", team: "Acme" }, "*": AUTH } } }), check: has("stdout", "  From:  @bot (U0000000B) — Acme\n") },
  { name: "upload: an empty --code asks for one", args: ["upload", "#general", "a.txt", "--code="], files: TXT, fixtures: WORLD, check: (o) => expect(o.stderr).not.toContain("mismatch") },
  { name: "upload: --code given twice", args: ["upload", "#general", "a.txt", "--code", "a", "--code", "b"], files: TXT, fixtures: WORLD, check: has("stderr", "Code mismatch (got a,b") },
  { name: "upload: the clock line", args: ["upload", "#general", "a.txt"], env: CLOCK, files: TXT, fixtures: WORLD, check: has("stdout", "🕐 <now>") },
  { name: "upload: an unknown channel", args: ["upload", "#nope", "a.txt"], files: TXT, fixtures: WORLD, check: all(exits(1), has("stderr", "channel not found: #nope")) },
];
const UPLOAD_SENT: Case[] = [
  { name: "upload: sent", args: ["upload", "#general", "a.txt"], files: TXT, fixtures: WORLD, check: all(exits(0), has("stdout", "✓ Uploaded (file_id: F00000001, url: https://acme.slack.com/files/U00000001/F00000001/test.txt)\n"), bodyOf("upload-slot", "hello"), bodyOf("files.completeUploadExternal", '{"files":[{"id":"F00000001","title":"a.txt"}],"channel_id":"C00000001"}')) },
  { name: "upload: a batch, the comment on the first", args: ["upload", "#general:1700000000.000100", "a.txt", "docs/b.md", "--comment", "here they are", "--title", "ignored"], files: TXT, fixtures: WORLD, check: all(has("stdout", "[1/2] ✓ Uploaded"), has("stdout", "[2/2] ✓ Uploaded"), called("files.completeUploadExternal", 2), bodyOf("files.completeUploadExternal", '"thread_ts":"1700000000.000100","initial_comment":"here they are"}')) },
  { name: "upload: bytes that are not text", args: ["upload", "C00000002", "img.bin", "--title", "Image"], files: TXT, build: BIN, fixtures: WORLD, check: bodyOf("upload-slot", `base64:${PNG}`) },
  { name: "upload: an empty file", args: ["upload", "#general", "empty.txt"], files: TXT, fixtures: WORLD, check: (o) => expect(o.requests.find((r) => r.method === "files.getUploadURLExternal")?.params).toEqual({ filename: "empty.txt", length: "0" }) },
  { name: "upload: --user-id opens the DM first", args: ["upload", "@someone", "a.txt", "--user-id", "U00000002"], files: TXT, fixtures: WORLD, check: all(called("conversations.open"), bodyOf("files.completeUploadExternal", '"channel_id":"C00000099"')) },
  { name: "upload: --as-bot", args: ["upload", "#general", "a.txt", "--as-bot"], env: { SLACK_BOT_TOKEN: "xoxb-fake-bot" }, files: TXT, fixtures: WORLD, check: (o) => expect(o.requests.at(-1)?.auth).toBe("Bearer xoxb-fake-bot") },
  { name: "upload: the cookie of a desktop token", args: ["upload", "#general", "a.txt"], env: { SLACK_TOKEN: "xoxc-fake", SLACK_COOKIE: "xoxd-fake" }, files: TXT, fixtures: WORLD, check: (o) => expect(o.requests.at(-1)?.cookie).toBe("d=xoxd-fake") },
  { name: "upload: no permalink back", args: ["upload", "#general", "a.txt"], files: TXT, fixtures: fx({ "files.completeUploadExternal": { ok: true, files: [{ id: "F00000001" }] } }), check: has("stdout", "✓ Uploaded (file_id: F00000001)\n") },
  { name: "upload: files as an object", args: ["upload", "#general", "a.txt"], files: TXT, fixtures: fx({ "files.completeUploadExternal": { ok: true, files: { 0: { permalink: 7 } } } }), check: has("stdout", ", url: 7)") },
  { name: "upload: a file id that is a number", args: ["upload", "#general", "a.txt"], files: TXT, fixtures: urlFx({ ok: true, upload_url: SLOT, file_id: 12 }), check: all(has("stdout", "(file_id: 12,"), bodyOf("files.completeUploadExternal", '"id":12,')) },
  { name: "upload: no upload URL", args: ["upload", "#general", "a.txt"], files: TXT, fixtures: urlFx({ ok: true, file_id: "F1" }), check: all(exits(1), has("stderr", "files.getUploadURLExternal returned no upload_url/file_id")) },
  { name: "upload: files.getUploadURLExternal refuses", args: ["upload", "#general", "a.txt"], files: TXT, fixtures: urlFx({ ok: false, error: "invalid_auth" }), check: has("stderr", "Slack error on files.getUploadURLExternal?filename=a.txt&length=5: invalid_auth") },
  { name: "upload: the upload URL does not answer", args: ["upload", "#general", "a.txt"], files: TXT, fixtures: urlFx({ ok: true, upload_url: "http://127.0.0.1:1/slot", file_id: "F1" }), check: all(exits(1), has("stderr", "Slack request failed on the upload: no answer from http://127.0.0.1:1")) },
  { name: "upload: the upload is refused", args: ["upload", "#general", "a.txt"], files: TXT, fixtures: fx({ "upload-slot": { __status: 500, __raw: "boom" } }), check: all(exits(1), has("stderr", "Upload PUT failed: 500 Internal Server Error")) },
  { name: "upload: refused in the server's words", args: ["upload", "#general", "a.txt"], files: TXT, fixtures: fx({ "upload-slot": { __status: 413, __statusText: "Way Too Big" } }), check: has("stderr", "Upload PUT failed: 413 Way Too Big") },
  { name: "upload: the second file's upload refused", args: ["upload", "#general", "a.txt", "docs/b.md"], files: TXT, fixtures: fx({ "upload-slot": { __sequence: [{ __raw: "ok" }, { __status: 502 }] } }), check: all(has("stdout", "[1/2] ✓ Uploaded"), has("stderr", "Upload PUT failed: 502 Bad Gateway")) },
  { name: "upload: files.completeUploadExternal refuses", args: ["upload", "#general", "a.txt"], files: TXT, fixtures: fx({ "files.completeUploadExternal": { ok: false, error: "invalid_channel" } }), check: all(exits(1), has("stderr", "Slack error on files.completeUploadExternal: invalid_channel")) },
  { name: "upload: its answer is not JSON", args: ["upload", "#general", "a.txt"], files: TXT, fixtures: fx({ "files.completeUploadExternal": { __raw: "<html>" } }), check: has("stderr", "Slack error on files.completeUploadExternal: the answer (HTTP 200) is not JSON") },
  // fetch(String(url)) for an upload URL that is not a string.
  { name: "upload: an upload URL that is not a string", args: ["upload", "#general", "a.txt"], files: TXT, fixtures: urlFx({ ok: true, upload_url: ["x"], file_id: "F1" }), check: exits(1) },
  // Arrays of an option given twice, into the JSON body as they are.
  { name: "upload --title twice, sent", args: ["upload", "#general", "a.txt", "--title", "a", "--title", "b"], files: TXT, fixtures: WORLD, check: bodyOf("files.completeUploadExternal", '"title":["a","b"]') },
  { name: "upload --channel-id twice, sent without an identity", args: ["upload", "#general", "a.txt", "--channel-id", "C1", "--channel-id", "C2"], files: TXT, fixtures: { ...WORLD, "auth.test": { ok: false, error: "invalid_auth" } }, check: bodyOf("files.completeUploadExternal", '"channel_id":["C1","C2"]') },
  // readFileSync of a directory, after the upload URL is asked for.
  { name: "upload: a directory, sent", args: ["upload", "#general", "docs"], files: TXT, fixtures: WORLD, check: all(exits(1), called("files.getUploadURLExternal")) },
];

// ─────────────────────────────── handed back ───────────────────────────────

const HANDED_BACK: Route[] = [
];

// What JavaScript itself decides: a capital sigma's lower case, a file: URL
// fetch reads, a redirect fetch follows.
const RUNTIME: Case[] = [
  { name: "runtime: channel create Σ", args: ["channel", "create", "Σ-team"] },
  { name: "runtime: channel rename to Σ", args: ["channel", "rename", "general", "ΣX"] },
  { name: "runtime: channel invite @Σ", args: ["channel", "invite", "#general", "@Σ"] },
  { name: "runtime: channel create --invite @Σ", args: ["channel", "create", "x", "--invite", "@Σ"] },
  { name: "runtime: download of a file: URL", args: ["download", "F00000002"], fixtures: fileInfo("F00000002", { url_private: "file:///etc/hostname" }), skip: { win32: "bun 1.4 on Windows ends the command at a file: fetch, exit 0, nothing said" } },
  { name: "runtime: download that redirects", args: ["download", "F00000002"], fixtures: dlWith({}, { __status: 302, __headers: { location: "{mock}/dl/y" } }) },
];

// A workspace's profile: its token, and for a desktop token its cookie.
const WORKSPACES: Case[] = [
  { name: "-w: download with a desktop session", args: ["download", "F00000001", "-w", "acme-alice"], files: PROFILES_FILE, fixtures: DL_FX, check: (o) => expect(o.requests.map((r) => [r.auth, r.cookie])).toEqual([["Bearer xoxc-acme-alice", "d=xoxd-shared"], ["Bearer xoxc-acme-alice", "d=xoxd-shared"]]) },
  { name: "-w: files ls --as-user", args: ["files", "ls", "-w", "other", "--as-user"], files: PROFILES_FILE, fixtures: FILES_FX, check: (o) => expect(o.requests[0]?.auth).toBe("Bearer xoxp-other") },
  { name: "-w: rename --dry-run", args: ["channel", "rename", "general", "x", "--dry-run", "-w", "acme-alice"], files: PROFILES_FILE, fixtures: WORLD },
  { name: "-w: the upload preview", args: ["upload", "#general", "a.txt", "-w", "acme-alice"], files: { ...PROFILES_FILE, ...TXT }, fixtures: WORLD, check: exits(1) },
];

// On a terminal: stderr in red, as bun's console.error writes it.
const TERMINAL: Case[] = [
  { name: "terminal: download, not a file ref", args: ["download", "nope"], fixtures: DL_FX, check: has("stdout", "\x1b[31mNot a file ID") },
  { name: "terminal: upload, the preview", args: ["upload", "#general", "a.txt"], files: TXT, fixtures: WORLD, check: has("stdout", "\x1b[31mRerun with --code=") },
  { name: "terminal: rename, refused", args: ["channel", "rename", "@alice", "x"], fixtures: WORLD, check: has("stdout", "\x1b[31mError: @alice is a DM") },
];

/** Only auth.test was asked (the gate's identity). */
function noRequestsBut(method: string) {
  return (o: Outcome) => expect(o.requests.map((r) => r.method)).toEqual([method]);
}

native("parity: channel invite", INVITE);
native("parity: channel invite and create --as-bot", AS_BOT);
confirmed("parity: channel invite and create --as-bot, sent", AS_BOT_SENT);
confirmed("parity: channel invite, sent", INVITE_SENT);
native("parity: channel create", CREATE);
confirmed("parity: channel create, sent", CREATE_SENT);
native("parity: channel rename", RENAME);
confirmed("parity: channel rename, sent", RENAME_SENT);
native("parity: files ls", FILES_LS);
native("parity: download", DOWNLOAD);
native("parity: upload", UPLOAD);
confirmed("parity: upload, sent", UPLOAD_SENT);
native("parity: channel writes and files with -w", WORKSPACES);
native("parity: channel writes and files, what JavaScript itself decides", RUNTIME);
handedBack("parity: channel writes and files handed back", HANDED_BACK.map((r) => ({ ...r, env: { ...QUIET, ...r.env } })));
onATerminal("parity: channel writes and files on a terminal", TERMINAL.map(q));

// A rename refused with an error named like one of Object.prototype's
// properties: the handler's `hint[errCode]` finds the function (or the
// prototype), and console.error prints it as bun inspects it.
confirmed("parity: channel rename, refused with a prototype's name", [
  "constructor", "__proto__", "toString", "hasOwnProperty", "valueOf", "__lookupSetter__",
].map((error) => renameRefused(error, error === "constructor" ? "[Function: Object]" : error === "__proto__" ? "[Object: null prototype] {}" : `[Function: ${error}]`)));
