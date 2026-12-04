// Parity: what ts/cli.ts main() and ts/slack.ts say about the run itself,
// for every command (rs/src/out.rs, rs/src/api.rs, rs/src/config.rs):
//
//   - SLACK_HUB_TIMING=1 (or SLACK_TERM_TIMING): one stderr line per Slack
//     call (method, status, ms; `cached` for a read-cache hit) and one at
//     exit, the runner keeping what was called and where the lines fall;
//   - the token's source, by name: the note when an environment token wins
//     over profiles.json (the handler's tok(), once per run), and the source
//     named in an auth failure;
//   - the read cache: auth.test, conversations.info and users.info asked
//     once per command (for a minute), emptied by a write.
//
// The binary runs with the real package as its root and
// RUSTIFY_HANDBACK_TRACE set: a hand-back would print the trace line.
import { describe, test, expect } from "../harness.ts";
import {
  AUTH, ENABLED, ONE, PROFILES_FILE, ROOT, RS_IMPL, SELF, TS_IMPL, USERS, all, ch, dump, exits, has, run, same,
  type Case, type InlineFixtures, type Outcome,
} from "./runner.ts";

const NATIVE_ENV = SELF ? {} : { SLACK_HUB_PACKAGE_ROOT: ROOT, RUSTIFY_HANDBACK_TRACE: "1" };

function nativeParity(title: string, cases: Case[]): void {
  describe.skipIf(!ENABLED)(title, () => {
    for (const c of cases) {
      test(c.name, { timeout: 60_000 }, async () => {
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

const QUIET = { SLACK_QUIET_TZ: "Invalid/Zone", SLACK_HUB_ATTRIBUTION: "off" };
const timed = (o: Outcome) => expect(o.stderr).toContain("slack-hub timing: <s>s ");
// The last run of timing lines is compared in any order (runner.ts timings).
const exitLine = (o: Outcome) => expect(o.stderr).toContain("slack-hub timing: <s>s exit\n");
const count = (method: string, n: number) => (o: Outcome) => expect(o.requests.filter((r) => r.method === method).length).toBe(n);

/** A channel, its last message, and the people in it. */
const SEND_FX: InlineFixtures = {
  ...AUTH,
  "conversations.list": { ok: true, channels: [{ id: "C00000001", name: "general" }] },
  "conversations.history": { ok: true, messages: [{ type: "message", user: "U00000001", ts: "1700000500.000100", text: "ship it?" }] },
  "chat.getPermalink": { ok: true, permalink: "https://acme.slack.com/archives/C00000001/p1700000000000100" },
  ...USERS,
};
const THREAD_FX = { "conversations.replies": { ok: true, messages: [{ user: "U00000001", ts: "1700000000.000100", text: "root" }, { user: "U00000001", ts: "1700000001.000100", text: "again" }] }, ...USERS };

// ─────────────────────────────── SLACK_HUB_TIMING ───────────────────────────────

const TIMING: Case[] = [
  { name: "timing: search, a line per call and at exit", args: ["search", "deploy"], env: { SLACK_HUB_TIMING: "1" }, fixtures: ONE(), check: all(exits(0), has("stderr", "slack-hub timing: <s>s search.messages 200 <ms>ms\n"), exitLine) },
  { name: "timing: SLACK_TERM_TIMING, news", args: ["news", "-l", "2"], env: { SLACK_TERM_TIMING: "1" }, fixtures: ONE(), check: all(timed, exitLine) },
  { name: "timing: a thread whose author is asked once, then cached", args: ["thread", "C00000001", "1700000000.000100"], env: { SLACK_HUB_TIMING: "1" }, fixtures: THREAD_FX, check: all(timed, count("users.info", 1)) },
  { name: "timing: a failing call says its status", args: ["channel", "ls"], env: { SLACK_HUB_TIMING: "1" }, fixtures: { "conversations.list": { ok: false, error: "missing_scope", __status: 403 } }, check: all(exits(1), has("stderr", "conversations.list 403 <ms>ms")) },
  { name: "timing: a rate limit, waited out", args: ["channel", "ls"], env: { SLACK_HUB_TIMING: "1" }, fixtures: { "conversations.list": { __sequence: [{ ok: false, error: "ratelimited", __status: 429, __retryAfter: 0 }, { ok: true, channels: [ch("general")] }] } }, check: has("stderr", "conversations.list 429 <ms>ms") },
  { name: "timing: a send's gate", args: ["send", "#general", "hi"], env: { ...QUIET, SLACK_HUB_TIMING: "1" }, fixtures: SEND_FX, check: all(exits(1), exitLine) },
  { name: "timing: --help says only when it exits", args: ["--help"], env: { SLACK_HUB_TIMING: "1" }, check: all(exits(0), (o) => expect(o.stderr).toBe("slack-hub timing: <s>s exit\n")) },
  { name: "timing: a usage error", args: ["search"], env: { SLACK_HUB_TIMING: "1" }, check: all(exits(1), exitLine) },
  { name: "timing: the middleware's refusal", args: ["search", "q"], env: { SLACK_HUB_TIMING: "1", SLACK_TOKEN: null }, check: all(exits(1), exitLine) },
  { name: "timing: an unknown identity", args: ["@nobody", "search", "q"], env: { SLACK_HUB_TIMING: "1" }, check: all(exits(2), exitLine) },
  { name: "timing: set in a dotenv file", args: ["search", "deploy"], files: { ".config/slack-cli/.env": "SLACK_HUB_TIMING=1\n" }, fixtures: ONE(), check: exitLine },
  { name: "timing: only 1 turns it on", args: ["search", "deploy"], env: { SLACK_HUB_TIMING: "true", SLACK_TERM_TIMING: "1" }, fixtures: ONE(), check: (o) => expect(o.stderr).not.toContain("timing") },
  { name: "timing: SLACK_TERM_TIMING when SLACK_HUB_TIMING is 0", args: ["search", "deploy"], env: { SLACK_HUB_TIMING: "0", SLACK_TERM_TIMING: "1" }, fixtures: ONE(), check: (o) => expect(o.stderr).toBe("") },
];

// ─────────────────────────────── the token's source ───────────────────────────────

const INVALID = (method: string): InlineFixtures => ({ [method]: { ok: false, error: "invalid_auth" } });
const OPS = { ".config/slack-hub/settings.yml": "identities:\n  ops: {kind: bot, env: OPS}\n  carol: {kind: user, env: CAROL}\n" };

const SOURCE: Case[] = [
  { name: "source: SLACK_TOKEN over profiles.json, the note", args: ["search", "deploy"], files: PROFILES_FILE, fixtures: ONE(), check: has("stderr", "note: using SLACK_TOKEN, which overrides profiles.json (") },
  { name: "source: and SLACK_COOKIE", args: ["search", "deploy"], env: { SLACK_COOKIE: "xoxd-c" }, files: PROFILES_FILE, fixtures: ONE(), check: has("stderr", "note: using SLACK_TOKEN (and SLACK_COOKIE), which overrides") },
  { name: "source: SLACK_TOKEN from a dotenv file", args: ["channel", "ls"], env: { SLACK_TOKEN: null }, files: { ...PROFILES_FILE, ".config/slack-cli/.env": "SLACK_TOKEN=xoxp-dotenv\n" }, fixtures: { "conversations.list": { ok: true, channels: [] } }, check: has("stderr", "note: using SLACK_TOKEN in <tmp>/home/.config/slack-cli/.env, which overrides") },
  { name: "source: a SLACK_TOKEN above the working directory", args: ["user", "ls"], env: { SLACK_TOKEN: null }, files: { ...PROFILES_FILE, "work/.slack-hub/.env.local": "SLACK_TOKEN=xoxp-walked\n" }, fixtures: { "users.list": { ok: true, members: [] } }, check: has("stderr", "note: using SLACK_TOKEN (from an env file above the current directory), which overrides") },
  { name: "source: no profiles, no note", args: ["search", "deploy"], fixtures: ONE(), check: (o) => expect(o.stderr).not.toContain("note:") },
  { name: "source: -w picks a profile, no note", args: ["search", "deploy", "-w", "other"], files: PROFILES_FILE, fixtures: ONE(), check: (o) => expect(o.stderr).not.toContain("note:") },
  { name: "source: an identity, no note", args: ["@carol", "search", "deploy"], env: { CAROL: "xoxp-carol" }, files: { ...OPS, ...PROFILES_FILE }, fixtures: ONE(), check: (o) => expect(o.stderr).not.toContain("note:") },
  { name: "source: the note once, before the gate", args: ["send", "#general", "hi"], env: QUIET, files: PROFILES_FILE, fixtures: SEND_FX, check: all(exits(1), (o) => expect(o.stderr.split("note: using").length).toBe(2)) },
  { name: "source: an empty message is refused before tok()", args: ["send", "#general", " "], files: PROFILES_FILE, fixtures: SEND_FX, check: all(exits(1), (o) => expect(o.stderr).toBe("Error: message is empty\n")) },
  { name: "source: send --as-bot --no-mentions never asks tok()", args: ["send", "#general", "hi", "--as-bot", "--no-mentions"], env: { ...QUIET, SLACK_BOT_TOKEN: "xoxb-bot" }, files: PROFILES_FILE, fixtures: SEND_FX, check: (o) => expect(o.stderr).not.toContain("note:") },
  { name: "source: lists create asks no tok()", args: ["lists", "create", "x"], files: PROFILES_FILE, check: (o) => expect(o.stderr).not.toContain("note:") },
  { name: "source: an auth failure names SLACK_TOKEN", args: ["search", "deploy"], fixtures: INVALID("search.messages"), check: all(exits(1), has("stderr", ": invalid_auth (token from SLACK_TOKEN)\n")) },
  { name: "source: … or the profile -w picked", args: ["channel", "ls", "-w", "other"], files: PROFILES_FILE, fixtures: INVALID("conversations.list"), check: has("stderr", "invalid_auth (token from profile \"other\" (--workspace))") },
  { name: "source: … or the profile a lock file picked", args: ["channel", "ls"], env: { SLACK_TOKEN: null }, files: { ...PROFILES_FILE, ".slack-cli/workspace": "other" }, fixtures: INVALID("conversations.list"), check: has("stderr", "(token from profile \"other\" (~/.slack-cli/workspace))") },
  { name: "source: … or SLACK_WORKSPACE's", args: ["channel", "ls"], env: { SLACK_TOKEN: null, SLACK_WORKSPACE: "other" }, files: PROFILES_FILE, fixtures: INVALID("conversations.list"), check: has("stderr", "(token from profile \"other\" (SLACK_WORKSPACE))") },
  { name: "source: … or the dotenv file", args: ["channel", "ls"], env: { SLACK_TOKEN: null }, files: { ".config/slack-cli/.env": "SLACK_TOKEN=xoxp-dotenv\n" }, fixtures: INVALID("conversations.list"), check: has("stderr", "(token from SLACK_TOKEN in <tmp>/home/.config/slack-cli/.env)") },
  { name: "source: … or the legacy variable", args: ["channel", "ls"], env: { SLACK_TOKEN: null, SLACK_MCP_XOXP_TOKEN: "xoxp-legacy" }, fixtures: INVALID("conversations.list"), check: has("stderr", "(token from SLACK_MCP_XOXP_TOKEN)") },
  { name: "source: … or the identity", args: ["@carol", "channel", "ls"], env: { CAROL: "xoxp-carol" }, files: OPS, fixtures: INVALID("conversations.list"), check: has("stderr", "(token from identity @carol)") },
  { name: "source: a bot token's failure names the bot token", args: ["@ops", "channel", "ls"], env: { OPS: "xoxb-ops" }, files: OPS, fixtures: { "conversations.list": { ok: false, error: "token_revoked" } }, check: has("stderr", "token_revoked (bot token from identity @ops)") },
  { name: "source: not for other errors", args: ["search", "deploy"], fixtures: { "search.messages": { ok: false, error: "channel_not_found" } }, check: (o) => expect(o.stderr).not.toContain("token from") },
  { name: "source: auth.test's own failure stays as it was", args: ["send", "#general", "hi"], env: QUIET, fixtures: { ...SEND_FX, "auth.test": { ok: false, error: "invalid_auth" } }, check: has("stdout", "(unknown — auth.test failed)") },
];

// ─────────────────────────────── the read cache ───────────────────────────────

const CACHE: Case[] = [
  { name: "cache: a DM's conversations.info and its person, once each", args: ["send", "D00000001", "hi"], env: QUIET, fixtures: { ...SEND_FX, "conversations.info__channel=D00000001": { ok: true, channel: { id: "D00000001", is_im: true, user: "U00000001" } } }, check: all(count("conversations.info", 1), count("users.info", 1), count("auth.test", 1)) },
  { name: "cache: a failed lookup is asked again", args: ["send", "C00000001", "hi"], env: QUIET, fixtures: SEND_FX, check: count("conversations.info", 1) },
  { name: "cache: a thread's people off a terminal: none asked", args: ["send", "#general:1700000000.000100", "hi"], env: QUIET, fixtures: { ...SEND_FX, ...THREAD_FX }, check: count("users.info", 0) },
];

nativeParity("parity: SLACK_HUB_TIMING", TIMING);
nativeParity("parity: the token's source", SOURCE);
nativeParity("parity: the read cache", CACHE);
