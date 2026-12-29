// Parity for the long-running commands — `agent status|run`, `inbox listen`,
// `tail`, `stream`, `watch` — served by the Rust binary (rs/src/agent.rs, inbox.rs,
// tail.rs, stream.rs, relay.rs, ws.rs, on rs/src/realtime.rs). See
// tests/parity.test.ts for what a case compares.
//
// Each case ends on its own (`--once`, `--exit-on-message`, `--timeout`, a
// command that exits) or with `stop`: a signal sent once a line has been
// printed, whose handling (exit code, the final writes, what is left on
// disk) is then compared. Cursors and `oldest` come from the clock: `nowTs`
// makes them `<now-N>`. The relay (`/ws`, `/stream`) and RTM are the mock's
// scripted WebSocket and SSE endpoints; those connections are compared apart
// from the Web API calls (`sockets`).
import { AUTH, ROOT, USERS, WIN, withoutCheck, all, exits, has, native, parity, type Case, type InlineFixtures, type NativeCase, type Outcome } from "./runner.ts";
import { describe, expect, test } from "../harness.ts";
import { join } from "node:path";
import { createHash } from "node:crypto";
import { spawnSync } from "node:child_process";
import { VERSION } from "../../sdk/version.ts";

const noRequests = (o: Outcome) => expect(o.requests).toEqual([]);
const calls = (...methods: string[]) => (o: Outcome) => expect(o.requests.map((r) => r.method)).toEqual(methods);

// ─────────────────────────────── agent ───────────────────────────────

const BOT = { SLACK_BOT_TOKEN: "xoxb-fake-bot" };
const ROOT_TS = "C00000001:1700000000.000100";
const OK: InlineFixtures = { "agents.sessions.setStatus": { ok: true }, "agents.sessions.rename": { ok: true } };
const CHANNELS: InlineFixtures = { "conversations.list": { ok: true, channels: [{ id: "C00000002", name: "general" }] } };
const SCOPE_ALIAS = { "work/.slack-hub/settings.yml": "subscriptions:\n  board:\n    channel: C00000003\n    thread_ts: \"1700000000.000300\"\n" };

const AGENT_STATUS: Case[] = [
  { name: "agent status: processing", args: ["agent", "status", ROOT_TS, "processing"], env: BOT, fixtures: OK, check: all(exits(0), calls("agents.sessions.setStatus")) },
  { name: "agent status: --title renames the session", args: ["agent", "status", ROOT_TS, "active", "--title", "Working on it — 作業中"], env: BOT, fixtures: OK, check: calls("agents.sessions.setStatus", "agents.sessions.rename") },
  { name: "agent status: no bot token", args: ["agent", "status", ROOT_TS, "closed"], fixtures: OK, check: all(exits(1), has("stderr", "Agent commands require a bot token (xoxb)"), noRequests) },
  // Given twice, yargs makes an option an array: title.trim is not a
  // function; the env name, `A,B`, is not one.
  { name: "agent status: --title given twice", args: ["agent", "status", ROOT_TS, "active", "--title", "a", "--title", "b"], env: BOT, fixtures: OK, check: all(exits(1), has("stderr", "title.trim is not a function"), noRequests) },
  { name: "agent status: --bot-token-env given twice", args: ["agent", "status", ROOT_TS, "active", "--bot-token-env", "A", "--bot-token-env", "B"], env: BOT, fixtures: OK, check: all(exits(1), has("stderr", "--bot-token-env must name an environment variable"), noRequests) },
  { name: "agent status: a user token in SLACK_BOT_TOKEN", args: ["agent", "status", ROOT_TS, "closed"], env: { SLACK_BOT_TOKEN: "xoxp-user" }, fixtures: OK, check: exits(1) },
  { name: "agent status: --bot-token-env", args: ["agent", "status", ROOT_TS, "suspended", "--bot-token-env", "MY_AGENT_BOT"], env: { MY_AGENT_BOT: "xoxb-fake-agent" }, fixtures: OK, check: exits(0) },
  { name: "agent status: --bot-token-env holding a user token", args: ["agent", "status", ROOT_TS, "active", "--bot-token-env", "MY_AGENT_BOT"], env: { ...BOT, MY_AGENT_BOT: "xoxc-x" }, fixtures: OK, check: exits(1) },
  { name: "agent status: --bot-token-env that is a token", args: ["agent", "status", ROOT_TS, "active", "--bot-token-env", "xoxb-1-2"], env: BOT, fixtures: OK, check: has("stderr", "must name an environment variable") },
  { name: "agent status: --bot-token-env empty", args: ["agent", "status", ROOT_TS, "active", "--bot-token-env="], env: BOT, fixtures: OK, check: exits(1) },
  { name: "agent status: --bot-token-env unset", args: ["agent", "status", ROOT_TS, "active", "--bot-token-env", "NOT_SET_ANYWHERE"], env: BOT, fixtures: OK, check: exits(1) },
  { name: "agent status: a blank --title", args: ["agent", "status", ROOT_TS, "active", "--title", " \t "], env: BOT, fixtures: OK, check: all(exits(1), has("stderr", "--title must contain 1–200 characters."), noRequests) },
  { name: "agent status: a --title of 201 characters", args: ["agent", "status", ROOT_TS, "active", "--title", "x".repeat(201)], env: BOT, fixtures: OK, check: exits(1) },
  { name: "agent status: a --title of 200 emoji", args: ["agent", "status", ROOT_TS, "active", "--title", "🎉".repeat(200)], env: BOT, fixtures: OK, check: exits(0) },
  { name: "agent status: a target without a thread", args: ["agent", "status", "#general", "active"], env: BOT, fixtures: OK, check: all(exits(1), has("stderr", "Target must include a thread root")) },
  { name: "agent status: #channel:ts", args: ["agent", "status", "#general:1700000000.000200", "processing"], env: BOT, fixtures: { ...OK, ...CHANNELS }, check: calls("conversations.list", "agents.sessions.setStatus") },
  { name: "agent status: a channel that is not there", args: ["agent", "status", "#nope:1700000000.000200", "processing"], env: BOT, fixtures: { ...OK, ...CHANNELS }, check: all(exits(1), has("stderr", "channel not found: #nope")) },
  { name: "agent status: a permalink", args: ["agent", "status", "https://acme.slack.com/archives/C00000001/p1700000000000500?thread_ts=1700000000.000100&cid=C00000001", "active"], env: BOT, fixtures: OK },
  { name: "agent status: an ISO time", args: ["agent", "status", "C00000001:2023-11-14T22:13:20.000100Z", "active"], env: BOT, fixtures: OK },
  { name: "agent status: an alias", args: ["agent", "status", "board", "active"], env: BOT, fixtures: OK, files: SCOPE_ALIAS },
  { name: "agent status: missing_scope", args: ["agent", "status", ROOT_TS, "active"], env: BOT, fixtures: { "agents.sessions.setStatus": { ok: false, error: "missing_scope" } }, check: all(exits(1), has("stderr", "Agent sessions need a granular bot token")) },
  { name: "agent status: the rename fails", args: ["agent", "status", ROOT_TS, "active", "--title", "t"], env: BOT, fixtures: { "agents.sessions.setStatus": { ok: true }, "agents.sessions.rename": { ok: false, error: "invalid_title" } }, check: exits(1) },
  { name: "agent status: rate limited, then answered", args: ["agent", "status", ROOT_TS, "active"], env: BOT, fixtures: { "agents.sessions.setStatus": { __sequence: [{ __status: 429, __retryAfter: 0 }, { ok: true }] } }, check: has("stderr", "waiting") },
  { name: "agent status: an answer that is not JSON", args: ["agent", "status", ROOT_TS, "active"], env: BOT, fixtures: { "agents.sessions.setStatus": { __raw: "<html>" } }, check: exits(1) },
];

const RUN = ["agent", "run", ROOT_TS];
const AGENT_RUN: Case[] = [
  { name: "agent run: --every given twice", args: [...RUN, "--every", "1", "--every", "2", "--", "true"], env: BOT, fixtures: OK, check: all(exits(1), has("stderr", "--every must be greater than 0"), noRequests) },
  { name: "agent run: --title given twice", args: [...RUN, "--title", "a", "--title", "b", "--", "true"], env: BOT, fixtures: OK, check: all(exits(1), has("stderr", "title.trim is not a function"), noRequests) },
  { name: "agent run: the command's exit code", args: [...RUN, "--", "sh", "-c", "echo out; echo err >&2; exit 3"], env: BOT, fixtures: OK, check: all(exits(3), has("stdout", "out\n"), calls("agents.sessions.setStatus", "agents.sessions.setStatus")) },
  { name: "agent run: --close, --title", args: [...RUN, "--close", "--title", "build", "--", "true"], env: BOT, fixtures: OK, check: all(exits(0), calls("agents.sessions.setStatus", "agents.sessions.rename", "agents.sessions.setStatus")) },
  { name: "agent run: the command's own -- and options", args: [...RUN, "--", "sh", "-c", "echo \"$@\"", "x", "--", "--help", "-1"], env: BOT, fixtures: OK, check: has("stdout", "-- --help -1") },
  { name: "agent run: a command that is not there", args: [...RUN, "--", "no-such-command-p15"], env: BOT, fixtures: OK, check: all(exits(127), has("stderr", "agent: could not start command")) },
  { name: "agent run: a command that is not executable", args: [...RUN, "--", "/etc/passwd"], env: BOT, fixtures: OK, check: exits(127) },
  { name: "agent run: killed by a signal of its own", skip: { win32: "a child cannot end itself by a signal on Windows" }, args: [...RUN, "--", "sh", "-c", "kill -TERM $$"], env: BOT, fixtures: OK, check: exits(143) },
  { name: "agent run: no command", args: [...RUN], env: BOT, fixtures: OK, check: all(exits(1), has("stderr", "agent run requires -- <command...>")) },
  { name: "agent run: an empty command", args: [...RUN, "--", ""], env: BOT, fixtures: OK, check: exits(1) },
  { name: "agent run: --help after -- is the command's", args: ["agent", "run", "x", "--", "--help"], check: all(exits(1), has("stderr", "Agent commands require a bot token")) },
  { name: "agent run: --every 0", args: [...RUN, "--every", "0", "--", "true"], env: BOT, fixtures: OK, check: has("stderr", "--every must be greater than 0 and less than 3600 seconds.") },
  { name: "agent run: --every 3600", args: [...RUN, "--every", "3600", "--", "true"], env: BOT, fixtures: OK, check: exits(1) },
  { name: "agent run: a bad --title before --every", args: [...RUN, "--every", "0", "--title", "", "--", "true"], env: BOT, fixtures: OK, check: has("stderr", "--title") },
  { name: "agent run: the session cannot start", args: [...RUN, "--", "true"], env: BOT, fixtures: { "agents.sessions.setStatus": { ok: false, error: "not_in_channel" } }, check: all(exits(1), has("stderr", "agent: could not start agent session: Slack error on agents.sessions.setStatus: not_in_channel"), has("stderr", "agent: final status clear failed")) },
  { name: "agent run: the final status fails after a clean exit", args: [...RUN, "--", "true"], env: BOT, fixtures: { "agents.sessions.setStatus": { __sequence: [{ ok: true }, { ok: false, error: "fatal_error" }] } }, check: exits(1) },
  { name: "agent run: the final status fails after a failing command", args: [...RUN, "--", "sh", "-c", "exit 4"], env: BOT, fixtures: { "agents.sessions.setStatus": { __sequence: [{ ok: true }, { ok: false, error: "fatal_error" }] } }, check: exits(4) },
  { name: "agent run: the rename fails", args: [...RUN, "--title", "t", "--", "true"], env: BOT, fixtures: { "agents.sessions.setStatus": { ok: true }, "agents.sessions.rename": { ok: false, error: "invalid_title" } }, check: all(exits(1), has("stderr", "could not start agent session")) },
  {
    name: "agent run: a heartbeat every two seconds",
    args: [...RUN, "--every", "2", "--", "sh", "-c", "sleep 5"], env: BOT, fixtures: OK,
    check: calls(...Array(4).fill("agents.sessions.setStatus")),
  },
  {
    name: "agent run: a failed heartbeat is retried on the next tick",
    args: [...RUN, "--every", "2", "--", "sh", "-c", "sleep 5"], env: BOT,
    fixtures: { "agents.sessions.setStatus": { __sequence: [{ ok: true }, { ok: false, error: "internal_error" }, { ok: true }] } },
    check: all(exits(0), has("stderr", "agent: heartbeat failed; retrying on next tick: Slack error on agents.sessions.setStatus: internal_error")),
  },
  {
    name: "agent run: SIGTERM is passed on, and the exit is 143",
    args: [...RUN, "--", "sh", "-c", "echo started; exec sleep 5"], env: BOT, fixtures: OK,
    stop: { signal: "SIGTERM", when: "started", after: 100 },
    check: all(exits(143), calls("agents.sessions.setStatus", "agents.sessions.setStatus")),
  },
  {
    name: "agent run: SIGINT is passed on, and the exit is 130",
    args: [...RUN, "--close", "--", "sh", "-c", "echo started; exec sleep 5"], env: BOT, fixtures: OK,
    stop: { signal: "SIGINT", when: "started", after: 100 },
    check: exits(130),
  },
  {
    name: "agent run: a command that ignores SIGTERM still ends with 143",
    args: [...RUN, "--", "sh", "-c", "trap 'echo got; exit 0' TERM; echo started; sleep 1 & wait"], env: BOT, fixtures: OK,
    stop: { signal: "SIGTERM", when: "started", after: 100 },
    check: all(exits(143), has("stdout", "got")),
  },
];

// ─────────────────────────────── inbox listen ───────────────────────────────

const INBOX = "work/.slack-hub/inbox";
const entry = (ts: string, extra: Record<string, unknown> = {}): string => Bun.YAML.stringify({
  ts, channel: "C00000001", channel_name: "general", user: "U00000001", user_name: "alice", text: `message ${ts}`,
  permalink: `https://acme.slack.com/archives/C00000001/p${ts.replace(".", "")}`, alias: "board", received_at: "2026-01-02T03:04:05.678Z", ...extra,
}, null, 2) + "\n";
const ENTRIES = {
  "work/.slack-hub/archived/": "",
  [`${INBOX}/C00000001-1700000000.000300.yml`]: entry("1700000000.000300", { text: "multi\nline", files: 2, thread_ts: "1700000000.000100", user: "U00000002", alias: "lane" }),
  [`${INBOX}/C00000001-1700000000.000100.yml`]: entry("1700000000.000100"),
  [`${INBOX}/C00000001-1700000000.000200.yml`]: entry("1700000000.000200", { thread_ts: null, user: "U00000003" }),
  [`${INBOX}/C00000001-1700000000.000400.yml`]: entry("1700000000.000400", { thread_ts: 1700000000.0001 }),
  [`${INBOX}/no-text.yml`]: "ts: \"1700000000.000500\"\nchannel: C00000001\n",
  [`${INBOX}/notes.txt`]: "not yaml: [",
};
const LISTEN = ["inbox", "listen", "--timeout", "0"];

const INBOX_LISTEN: Case[] = [
  { name: "inbox listen: nothing there", args: LISTEN, check: all(exits(0), (o) => expect(o.stdout).toBe("")) },
  { name: "inbox listen: what is pending, by ts", args: LISTEN, files: ENTRIES, check: all(exits(0), has("stdout", '"file":"<tmp>/home/work/.slack-hub/inbox/C00000001-1700000000.000100.yml"'), noRequests) },
  { name: "inbox listen: --new-only", args: [...LISTEN, "--new-only"], files: ENTRIES, check: (o) => expect(o.stdout).toBe("") },
  { name: "inbox listen: --thread (a root ts)", args: [...LISTEN, "--thread", "1700000000.000100"], files: ENTRIES, check: has("stdout", "000300") },
  { name: "inbox listen: --thread that is a message's own ts", args: [...LISTEN, "--thread", "1700000000.000200"], files: ENTRIES },
  { name: "inbox listen: an empty --thread is no filter", args: [...LISTEN, "--thread="], files: ENTRIES },
  { name: "inbox listen: --alias", args: [...LISTEN, "--alias", "lane"], files: ENTRIES },
  { name: "inbox listen: --from, repeated", args: [...LISTEN, "--from", "U00000002", "--from", "U00000003"], files: ENTRIES },
  { name: "inbox listen: --from and --alias together", args: [...LISTEN, "--from", "U00000002", "--alias", "board"], files: ENTRIES, check: (o) => expect(o.stdout).toBe("") },
  { name: "inbox listen: for a second, each entry once", args: ["inbox", "listen", "--timeout", "1"], files: ENTRIES, check: exits(0) },
  { name: "inbox listen: a negative --timeout looks once", args: ["inbox", "listen", "--timeout", "-5"], files: ENTRIES },
  { name: "inbox listen: no token", args: LISTEN, env: { SLACK_TOKEN: null }, check: all(exits(1), has("stderr", "No Slack token found")) },
];

// ─────────────────────────────── tail ───────────────────────────────

const GENERAL: InlineFixtures = {
  ...CHANNELS, ...USERS, ...AUTH,
  "conversations.info": { ok: true, channel: { id: "C00000002", name: "general" } },
};
const msg = (ts: string, user: string, text: string, extra: Record<string, unknown> = {}) => ({ type: "message", ts, user, text, ...extra });
/** conversations.history: the seed (limit 1), then each poll's page, newest first. */
const history = (...pages: unknown[][]): InlineFixtures => ({
  "conversations.history": { __sequence: pages.map((messages) => ({ ok: true, messages })) },
});
const SEED = [msg("1700000000.000100", "U00000002", "before")];
const TAIL = ["tail", "#general", "--no-rtm"];
/** Polls once, then waits out the rest of a second. */
const ONCE = ["--timeout", "1s", "--interval", "5000"];

const TAIL_CASES: Case[] = [
  { name: "tail: no target", args: ["tail"], check: all(exits(1), has("stderr", "Usage: slack tail <#channel|@user>"), noRequests) },
  { name: "tail: an empty target", args: ["tail", ""], check: exits(1) },
  { name: "tail --me without a target", args: ["tail", "--me"], check: all(exits(1), has("stderr", "--me requires a <target> channel")) },
  { name: "tail: no token", args: TAIL, env: { SLACK_TOKEN: null }, check: all(exits(1), has("stderr", "No Slack token found")) },
  {
    name: "tail --exit-on-message: the first message from someone else",
    args: [...TAIL, "--exit-on-message"],
    fixtures: { ...GENERAL, ...history(SEED, [msg("1700000000.000300", "U00000001", "hi <@U00000002> <!date^1700000000^{date_short}|Nov 14>\nsecond line"), msg("1700000000.000200", "U00000009", "mine")]) },
    check: all(exits(0), has("stdout", "@alice:  hi @Bob Example"), calls("conversations.list", "conversations.info", "conversations.history", "auth.test", "conversations.history", "users.info", "users.info", "users.info")),
  },
  {
    name: "tail --exit-on-message: my own message does not end it",
    args: [...TAIL, "--exit-on-message", "--interval", "0"],
    fixtures: { ...GENERAL, ...history(SEED, [msg("1700000000.000200", "U00000009", "mine")], [], [msg("1700000000.000400", "U00000003", "theirs"), msg("1700000000.000200", "U00000009", "mine")]) },
    check: all(exits(0), has("stdout", "@U00000009:  mine"), has("stdout", "@carol:  theirs")),
  },
  { name: "tail: --timeout, one poll", args: [...TAIL, ...ONCE], fixtures: { ...GENERAL, ...history(SEED, [msg("1700000000.000200", "U00000001", "x", { thread_ts: "1700000000.000100" }), msg("1700000000.000150", "U00000001", "y", { subtype: "message_changed" })]) }, check: all(exits(0), has("stdout", "↳ @alice:  x")) },
  { name: "tail: an empty channel starts from now", args: [...TAIL, ...ONCE], fixtures: { ...GENERAL, ...history([], []) }, nowTs: [0], check: (o) => expect(o.requests.at(-1)?.params.oldest).toBe("<now>") },
  { name: "tail --since: from that long ago, nothing there", args: [...TAIL, ...ONCE, "--since", "2h"], fixtures: { ...GENERAL, ...history([]) }, nowTs: [7200], check: all(exits(0), has("stdout", "(no messages in the last 2h — watching for new)")) },
  { name: "tail --since: what came since", args: [...TAIL, ...ONCE, "--since", "90m"], fixtures: { ...GENERAL, ...history([msg("1700000000.000200", "U00000004", "a"), msg("1700000000.000100", "U00000007", "b", { username: "x" })]) }, nowTs: [5400] },
  { name: "tail: --since that is not a duration", args: [...TAIL, "--since", "2 hours"], fixtures: { ...GENERAL, ...history(SEED) }, check: all(exits(1), has("stderr", "Invalid --since format: \"2 hours\"")) },
  { name: "tail: --timeout that is not a duration", args: [...TAIL, "--timeout", "1w"], fixtures: GENERAL, check: all(exits(1), calls("conversations.list")) },
  { name: "tail --thread", args: [...TAIL, ...ONCE, "--thread", "1700000000.000100"], fixtures: { ...GENERAL, ...history(SEED, [msg("1700000000.000400", "U00000001", "other thread", { thread_ts: "1700000000.000050" }), msg("1700000000.000300", "U00000001", "in it", { thread_ts: "1700000000.000100" }), msg("1700000000.000200", "U00000001", "top")]) } },
  {
    name: "tail --watch-thread: the channel and one thread's replies",
    args: [...TAIL, ...ONCE, "--watch-thread", "https://acme.slack.com/archives/C00000002/p1700000000000100"],
    fixtures: {
      ...GENERAL, ...history(SEED, [msg("1700000000.000500", "U00000002", "a reply elsewhere", { thread_ts: "1700000000.000050" }), msg("1700000000.000200", "U00000001", "top")]),
      "conversations.replies": { ok: true, messages: [msg("1700000000.000100", "U00000002", "root"), msg("1700000000.000300", "U00000003", "reply", { thread_ts: "1700000000.000100" })] },
    },
    check: has("stdout", "↳ @carol:  reply"),
  },
  { name: "tail --watch-thread: 16 digits", args: [...TAIL, ...ONCE, "--watch-thread", "1700000000000100"], fixtures: { ...GENERAL, ...history(SEED, []), "conversations.replies": { ok: true, messages: [] } } },
  { name: "tail --watch-thread: not a ts", args: [...TAIL, "--watch-thread", "yesterday"], fixtures: { ...GENERAL, ...history(SEED) }, check: all(exits(1), has("stderr", "--watch-thread: \"yesterday\" is not a valid ts or permalink")) },
  { name: "tail --watch-thread: a permalink without a ts", args: [...TAIL, "--watch-thread", "https://acme.slack.com/archives/C00000002"], fixtures: { ...GENERAL, ...history(SEED) }, check: exits(1) },
  { name: "tail --me: only mentions of me", args: [...TAIL, ...ONCE, "--me"], fixtures: { ...GENERAL, ...history(SEED, [msg("1700000000.000300", "U00000001", "hey <@U00000009>"), msg("1700000000.000200", "U00000001", "not you")]) }, check: has("stdout", "hey @") },
  { name: "tail: an archived channel", args: [...TAIL, ...ONCE], fixtures: { ...GENERAL, "conversations.info": { ok: true, channel: { is_archived: true } }, ...history(SEED, []) }, check: has("stderr", "Warning: this channel is archived") },
  { name: "tail: not in the channel", args: [...TAIL], fixtures: { ...GENERAL, "conversations.info": { ok: false, error: "not_in_channel" } }, check: all(exits(1), has("stderr", "you are not a member")) },
  { name: "tail: missing_scope", args: [...TAIL], fixtures: { ...GENERAL, "conversations.info": { ok: false, error: "missing_scope" } }, check: exits(1) },
  { name: "tail: channel_not_found", args: ["tail", "C00000005", "--no-rtm"], fixtures: { ...GENERAL, "conversations.info": { ok: false, error: "channel_not_found" } }, check: exits(1) },
  { name: "tail: a preflight that fails otherwise goes on", args: [...TAIL, ...ONCE], fixtures: { ...GENERAL, "conversations.info": { __raw: "<html>" }, ...history(SEED, []) }, check: has("stderr", "Warning: preflight check failed: Slack error on conversations.info?channel=C00000002: the answer (HTTP 200) is not JSON") },
  { name: "tail: a channel that is not there", args: ["tail", "#nope"], fixtures: GENERAL, check: all(exits(1), has("stderr", "channel not found: #nope")) },
  { name: "tail: a history read that fails", args: [...TAIL, ...ONCE], fixtures: { ...GENERAL, "conversations.history": { __sequence: [{ ok: true, messages: SEED }, { ok: false, error: "fatal_error" }] } }, check: all(exits(1), has("stderr", "Slack error on conversations.history")) },
  {
    name: "tail: rate limited, it backs off and polls again",
    args: [...TAIL, "--exit-on-message"], env: { SLACK_RATELIMIT_WAIT_SEC: "0" },
    fixtures: { ...GENERAL, "conversations.history": { __sequence: [{ ok: true, messages: SEED }, { __status: 429, __retryAfter: 1 }, { ok: true, messages: [msg("1700000000.000300", "U00000002", "after the wait")] }] } },
    check: all(exits(0), has("stderr", "Warning: Slack rate limit hit — backing off for 1s")),
  },
  {
    name: "tail: SIGINT ends it with 0",
    args: [...TAIL],
    fixtures: { ...GENERAL, ...history(SEED, [msg("1700000000.000300", "U00000002", "one"), msg("1700000000.000200", "U00000001", "two")]) },
    stop: { signal: "SIGINT", when: "@bob:  one", after: 500 },
    check: all(exits(0), has("stdout", "@alice:  two\n")),
  },
  {
    name: "tail: messages seen are not printed again",
    args: [...TAIL, "--exit-on-message", "--interval", "0"],
    fixtures: { ...GENERAL, ...history(SEED, [msg("1700000000.000200", "U00000009", "mine")], [msg("1700000000.000300", "U00000002", "new"), msg("1700000000.000200", "U00000009", "mine"), msg("1700000000.000100", "U00000002", "before")]) },
  },
];

const RTM_ENV = { SLACK_TOKEN: "xoxc-fake-desktop", SLACK_COOKIE: "xoxd-fake" };
const RTM_SOCKET = (...steps: unknown[]): InlineFixtures => ({
  ...GENERAL,
  "client.boot": { ok: true, url: "{ws}/rtm", self: { id: "U00000009" } },
  rtm: { __ws: { steps } },
  ...history(SEED, []),
});

const RTM_CASES: Case[] = [
  {
    name: "tail over RTM: messages, a ping answered, three connections, then polling",
    args: ["tail", "#general"], env: RTM_ENV,
    fixtures: RTM_SOCKET(
      { send: { type: "hello" } },
      { send: { type: "message", channel: "C00000002", ts: "1700000000.000300", user: "U00000001", text: "over <@U00000003>" } },
      { wait: 100 },
      { send: { type: "message", channel: "C00000099", ts: "1700000000.000301", user: "U00000001", text: "elsewhere" } },
      { send: { type: "message", channel: "C00000002", ts: "1700000000.000302", text: "edit", subtype: "message_changed" } },
      { send: "not json" },
      { send: { type: "ping", id: 7 } },
      { until: "pong" },
      { send: { type: "message", channel: "C00000002", ts: "1700000000.000400", username: "deploy-bot", text: "bot\nlines", thread_ts: "1700000000.000100" } },
      { wait: 100 },
      { close: 1000 },
    ),
    stop: { signal: "SIGINT", when: "switching to polling", after: 1500 },
    check: all(exits(0), has("stderr", "Connected via RTM (experimental).\n"), has("stdout", "↳ @deploy-bot:  bot\n  lines")),
  },
  {
    name: "tail over RTM: SIGINT while connected",
    args: ["tail", "#general"], env: RTM_ENV,
    fixtures: RTM_SOCKET({ send: { type: "message", channel: "C00000002", ts: "1700000000.000300", user: "U00000002", text: "live" } }),
    stop: { signal: "SIGINT", when: "live", after: 500 },
    check: exits(0),
  },
  {
    name: "tail over RTM: a connection that is refused, three times",
    args: ["tail", "#general"], env: RTM_ENV,
    fixtures: { ...RTM_SOCKET(), rtm: { __ws: { refuse: 403 } } },
    stop: { signal: "SIGINT", when: "switching to polling", after: 1500 },
  },
  {
    name: "tail over RTM: client.boot fails",
    args: ["tail", "#general"], env: RTM_ENV,
    fixtures: { ...RTM_SOCKET(), "client.boot": { ok: false, error: "invalid_auth" } },
    stop: { signal: "SIGINT", when: "switching to polling", after: 1500 },
  },
  { name: "tail: --no-rtm with a desktop token polls", args: ["tail", "#general", "--no-rtm", ...ONCE], env: RTM_ENV, fixtures: RTM_SOCKET() },
  { name: "tail: --since with a desktop token polls", args: ["tail", "#general", "--since", "1m", ...ONCE], env: RTM_ENV, fixtures: RTM_SOCKET(), nowTs: [60] },
];

// ─────────────────────────────── stream ───────────────────────────────

// Message times relative to when this file loads, so both runs of a case
// (seconds apart) see them inside --since and the thread window.
const T0 = Math.floor(Date.now() / 1000);
const at = (agoSec: number, n = 100): string => `${T0 - agoSec}.${String(n).padStart(6, "0")}`;
/** A bell's message: after any run's start, so no channel's `since` hides it. */
const LATER = (n: number): string => `1900000000.${String(n).padStart(6, "0")}`;
const STATE_DIR = ".local/state/slack-hub/stream";
const CLOCK = [0, 5, 3600, 259200];
const BOT_ENV = { SLACK_BOT_TOKEN: "xoxb-fake-bot" };
const CONVERSATIONS = { ok: true, channels: [{ id: "C00000001", name: "general" }, { id: "D00000001", is_im: true, user: "U00000002" }, { id: "G00000001", name: "mpdm-alice--bob-1", is_mpim: true }, { name: "no id" }, "junk"] };
const byChannel = (pages: Record<string, unknown[]>): InlineFixtures => ({
  "conversations.history": { __by: "channel", ...Object.fromEntries(Object.entries(pages).map(([c, messages]) => [c, { ok: true, messages }])), "*": { ok: true, messages: [] } },
});
const STREAM_BASE: InlineFixtures = { ...USERS, ...AUTH, "users.conversations": CONVERSATIONS };
const MESSAGES = byChannel({
  C00000001: [
    msg(at(600, 300), "U00000001", "deploy finished &lt;ok&gt; &amp; done\nsecond line"),
    msg(at(700, 200), "U00000002", "nothing to see"),
    { ts: at(800, 100), bot_id: "B00000001", username: "ci-bot", text: "", attachments: [{ pretext: "Deploy", text: "build 12 passed", fallback: "x" }] },
    msg(at(900, 100), "U00000009", "deploy by me (never printed)"),
    msg(at(950, 100), "U00000001", "deploy joined", { subtype: "channel_join" }),
  ],
  D00000001: [msg(at(500, 100), "U00000002", "can you deploy?")],
  G00000001: [msg(at(400, 100), "U00000003", "DEPLOY in caps", { bot_profile: { name: "x" } })],
});
const ONCE_SINCE = ["--once", "--since", "1h"];
const STREAM = (...more: string[]) => ["stream", "-e", "deploy", ...more];

const STREAM_CASES: Case[] = [
  {
    name: "stream --once: matches across channels, as the user (no bot token)",
    args: STREAM(...ONCE_SINCE), fixtures: { ...STREAM_BASE, ...MESSAGES }, nowTs: CLOCK,
    check: all(exits(0), has("stderr", "slack stream: no bot token (SLACK_BOT_TOKEN)"), has("stdout", "#general  @Alice: deploy finished <ok> & done\n    second line"), has("stdout", "@Bob Example  @Bob Example: can you deploy?")),
  },
  { name: "stream --once --json, as the bot", args: STREAM(...ONCE_SINCE, "--json"), env: BOT_ENV, fixtures: { ...STREAM_BASE, ...MESSAGES }, nowTs: CLOCK, check: has("stdout", '"match":"grep"') },
  { name: "stream --once -i", args: ["stream", "-e", "DEPLOY", "-i", ...ONCE_SINCE], env: BOT_ENV, fixtures: { ...STREAM_BASE, ...MESSAGES }, nowTs: CLOCK, check: has("stdout", "DEPLOY in caps") },
  { name: "stream --once: no matches", args: ["stream", "-e", "rollback", ...ONCE_SINCE], env: BOT_ENV, fixtures: { ...STREAM_BASE, ...MESSAGES }, nowTs: CLOCK, check: all(exits(2), has("stderr", "slack stream: no matches in 3 channel(s)")) },
  { name: "stream --once: a first run starts from now", args: STREAM("--once"), env: BOT_ENV, fixtures: { ...STREAM_BASE, ...MESSAGES }, nowTs: CLOCK, check: exits(2) },
  {
    name: "stream --once: a regex with a slash, a class and an escape names its state file",
    args: ["stream", "-e", "de[/]ploy|a/b\\d", "--once"], env: BOT_ENV, fixtures: { ...STREAM_BASE, ...MESSAGES }, nowTs: CLOCK,
  },
  { name: "stream --once: an empty --grep matches everything", args: ["stream", "-e", "", ...ONCE_SINCE, "--json"], env: BOT_ENV, fixtures: { ...STREAM_BASE, ...MESSAGES }, nowTs: CLOCK },
  {
    name: "stream --once: the saved cursor goes on from the last run",
    args: STREAM("--once"), env: BOT_ENV, fixtures: { ...STREAM_BASE, ...MESSAGES }, nowTs: CLOCK,
    files: { [`${STATE_DIR}/state.json`]: "" },
    check: exits(2),
  },
  {
    name: "stream --once --state: an explicit cursor file, read and rewritten",
    args: STREAM("--once", "--state", "{home}/my-state.json"), env: BOT_ENV, fixtures: { ...STREAM_BASE, ...MESSAGES }, nowTs: CLOCK,
    files: { "my-state.json": JSON.stringify({ version: 1, identity: "U00000009", channels: { C00000001: { since: at(3000), cursor: at(750), threads: { [at(5 * 86400)]: at(5 * 86400) } }, C00000099: { since: "1", cursor: "1", threads: {} } }, seen: { "C00000001:1.0": 1, [`C00000001:${at(600, 300)}`]: Number(at(600, 300)) }, extra: [1.5, "kept"] }) },
    check: all(exits(2), has("stderr", "no matches")),
  },
  { name: "stream --once: a state file of another identity", args: STREAM("--once", "--state", "s.json"), env: BOT_ENV, fixtures: { ...STREAM_BASE, ...MESSAGES }, files: { "work/s.json": JSON.stringify({ version: 1, identity: "U00000001", channels: {} }) }, nowTs: CLOCK, check: all(exits(3), has("stderr", "belongs to identity U00000001, not U00000009")) },
  { name: "stream --once: a state file of another shape", args: STREAM("--once", "--state", "s.json"), env: BOT_ENV, fixtures: { ...STREAM_BASE, ...MESSAGES }, files: { "work/s.json": JSON.stringify({ version: 2, channels: {} }) }, nowTs: CLOCK, check: all(exits(3), has("stderr", "is not a slack stream state")) },
  { name: "stream --once: a state file in use by a live stream", args: STREAM("--once", "--state", "s.json"), env: BOT_ENV, fixtures: { ...STREAM_BASE, ...MESSAGES }, files: { "work/s.json.lock": "1\n" }, nowTs: CLOCK, check: all(exits(3), has("stderr", "another slack stream (pid 1) already uses s.json")) },
  { name: "stream --once: a stale lock is taken over", args: STREAM(...ONCE_SINCE, "--state", "s.json"), env: BOT_ENV, fixtures: { ...STREAM_BASE, ...MESSAGES }, files: { "work/s.json.lock": "999999999" }, nowTs: CLOCK, check: exits(0) },
  { name: "stream --once: XDG_STATE_HOME", args: STREAM(...ONCE_SINCE), env: { ...BOT_ENV, XDG_STATE_HOME: "{home}/xdg" }, fixtures: { ...STREAM_BASE, ...MESSAGES }, nowTs: CLOCK },
  { name: "stream --once: a legacy slack-term state dir", args: STREAM(...ONCE_SINCE), env: BOT_ENV, fixtures: { ...STREAM_BASE, ...MESSAGES }, files: { ".local/state/slack-term/": "" }, nowTs: CLOCK },
  {
    name: "stream --once: thread replies, a broadcast, and a thread outside the window",
    args: STREAM(...ONCE_SINCE, "--thread-window", "2h"), env: BOT_ENV, nowTs: [0, 5, 3600, 7200],
    fixtures: {
      ...STREAM_BASE,
      ...byChannel({ C00000001: [
        msg(at(3000), "U00000002", "the parent", { thread_ts: at(3000), latest_reply: at(100, 400), reply_count: 3 }),
        msg(at(200, 300), "U00000003", "deploy broadcast", { thread_ts: at(3000), subtype: "thread_broadcast" }),
        msg(at(9000), "U00000002", "old parent", { thread_ts: at(9000), latest_reply: at(50) }),
      ] }),
      "conversations.replies": { __by: "ts", [at(3000)]: { ok: true, messages: [
        msg(at(3000), "U00000002", "the parent", { thread_ts: at(3000) }),
        msg(at(300, 200), "U00000001", "deploy in thread", { thread_ts: at(3000) }),
        msg(at(200, 300), "U00000003", "deploy broadcast", { thread_ts: at(3000), subtype: "thread_broadcast" }),
        msg(at(100, 400), "U00000004", "no match", { thread_ts: at(3000) }),
      ] }, "*": { ok: true, messages: [] } },
    },
    check: all(exits(0), has("stdout", "↳ @Alice: deploy in thread")),
  },
  {
    name: "stream --threads-file: resume a months-old DM thread and deliver to its inbox",
    args: STREAM("--once", "--inbox", "--state", "s.json", "--threads-file", "threads.txt"),
    env: BOT_ENV, nowTs: CLOCK,
    files: {
      "work/threads.txt": `# Retained tracking thread\n\nD00000001:${at(90 * 86400)}\nD00000001:${at(90 * 86400)}\n`,
      "work/s.json": JSON.stringify({
        version: 1, identity: "U00000009",
        channels: { D00000001: { since: at(5000), cursor: at(1200), threads: { [at(90 * 86400)]: at(2400) } } },
      }),
      ".config/slack-hub/scopes": "{home}/work/.slack-hub\n",
      "work/.slack-hub/settings.yml": `subscriptions:\n  tracking: {channel: D00000001, thread_ts: "${at(90 * 86400)}"}\n`,
    },
    fixtures: {
      ...STREAM_BASE, ...byChannel({}),
      "conversations.replies": { __sequence: [
        { __status: 429, __retryAfter: 0 },
        { ok: true, messages: [
          msg(at(90 * 86400), "U00000009", "deploy parent"),
          msg(at(2500), "U00000002", "deploy already seen", { thread_ts: at(90 * 86400) }),
          msg(at(100), "U00000002", "deploy new reply", { thread_ts: at(90 * 86400) }),
        ] },
      ] },
    },
    check: all(exits(0), has("stdout", "deploy new reply"), (o) => {
      expect(o.stdout).not.toContain("deploy already seen");
      expect(o.stdout).not.toContain("deploy parent");
      const dmRequests = o.requests.filter((r) => r.params.channel === "D00000001");
      expect(dmRequests.filter((r) => r.method === "conversations.history").map((r) => r.params.oldest)).toEqual(["<now-259200>"]);
      expect(dmRequests.filter((r) => r.method === "conversations.replies").map((r) => [r.params.ts, r.params.oldest])).toEqual([
        [at(90 * 86400), at(2400)], [at(90 * 86400), at(2400)],
      ]);
      expect(Object.keys(o.files)).toContain(`work/.slack-hub/inbox/D00000001-${at(100)}.yml`);
      const state = JSON.parse(o.files["work/s.json"]!);
      expect(state.channels.D00000001.threads[at(90 * 86400)]).toBe("<now-5>");
    }),
  },
  {
    name: "stream --threads-file: a byte order mark, as some editors write",
    args: STREAM("--once", "--state", "s.json", "--threads-file", "threads.txt"), env: BOT_ENV, nowTs: CLOCK,
    files: { "work/threads.txt": `\uFEFFD00000001:${at(90 * 86400)}\r\n` },
    fixtures: { ...STREAM_BASE, ...byChannel({}), "conversations.replies": { ok: true, messages: [] } },
    check: (o) => expect(o.stderr).not.toContain("--threads-file"),
  },
  {
    name: "stream --threads-file: invalid rows identify the line before polling",
    args: STREAM("--once", "--threads-file", "threads.txt"), env: BOT_ENV, nowTs: CLOCK,
    fixtures: STREAM_BASE,
    files: { "work/threads.txt": "# thread roots\nD00000001:invalid\n" },
    check: all(exits(3), has("stderr", "--threads-file: threads.txt:2: expected CHANNEL_ID:THREAD_TS"), calls("auth.test")),
  },
  {
    name: "stream --once --replies-to self: replies in a thread the identity started",
    args: ["stream", "-e", "^never$", ...ONCE_SINCE, "--replies-to", "self", "--json"], env: BOT_ENV, nowTs: CLOCK,
    fixtures: {
      ...STREAM_BASE,
      ...byChannel({ C00000001: [msg(at(3000), "U00000009", "my question", { thread_ts: at(3000), latest_reply: at(200), reply_users: ["U00000001"], reply_users_count: 1 })] }),
      "conversations.replies": { ok: true, messages: [msg(at(3000), "U00000009", "my question", { thread_ts: at(3000) }), msg(at(200), "U00000001", "an answer", { thread_ts: at(3000), parent_user_id: "U00000009" })] },
    },
    check: has("stdout", '"match":"replies-to"'),
  },
  {
    name: "stream --once --replies-to: a bot id and its user id, a thread read for membership",
    args: ["stream", "-e", "^never$", ...ONCE_SINCE, "--replies-to", "B00000007", "--replies-to", "U00000004"], env: BOT_ENV, nowTs: CLOCK,
    fixtures: {
      ...STREAM_BASE, "bots.info": { ok: true, bot: { user_id: "U00000077" } },
      ...byChannel({ C00000001: [msg(at(3000), "U00000002", "a thread", { thread_ts: at(3000), latest_reply: at(200), reply_users: ["U00000001", "U00000002", "U00000003", "U00000005", "U00000006"], reply_users_count: 7 })] }),
      "conversations.replies": { ok: true, messages: [msg(at(3000), "U00000002", "a thread", { thread_ts: at(3000) }), { ts: at(2000), bot_id: "B00000007", text: "bot was here", thread_ts: at(3000) }, msg(at(200), "U00000001", "later reply", { thread_ts: at(3000) })] },
    },
    check: has("stdout", "↳ @Alice: later reply"),
  },
  { name: "stream --replies-to: not an id", args: STREAM("--once", "--replies-to", "alice"), env: BOT_ENV, fixtures: STREAM_BASE, nowTs: CLOCK, check: all(exits(1), has("stderr", "--replies-to: \"alice\" is not a user or bot id")) },
  { name: "stream --replies-to: a bot that bots.info cannot resolve", args: STREAM(...ONCE_SINCE, "--replies-to", "B00000008"), env: BOT_ENV, fixtures: { ...STREAM_BASE, ...MESSAGES, "bots.info": { ok: false, error: "bot_not_found" } }, nowTs: CLOCK, check: has("stderr", "cannot resolve its bot user id") },
  { name: "stream --channel: only those", args: STREAM(...ONCE_SINCE, "--channel", "#general", "--channel", "D00000001"), env: BOT_ENV, fixtures: { ...STREAM_BASE, ...MESSAGES, ...CHANNELS, "conversations.list": { ok: true, channels: [{ id: "C00000001", name: "general" }] }, "conversations.info": { __by: "channel", C00000001: { ok: true, channel: { id: "C00000001", name: "general", is_member: true } }, D00000001: { ok: true, channel: { id: "D00000001", is_im: true, user: "U00000002" } } } }, nowTs: CLOCK },
  { name: "stream --channel: one the identity is not in", args: STREAM("--once", "--channel", "C00000005"), env: BOT_ENV, fixtures: { ...STREAM_BASE, "conversations.info": { ok: true, channel: { id: "C00000005", name: "x", is_member: false } } }, nowTs: CLOCK, check: all(exits(3), has("stderr", "--channel C00000005: the identity is not a member of it")) },
  { name: "stream --channel: one that cannot be resolved", args: STREAM("--once", "--channel", "#nope"), env: BOT_ENV, fixtures: { ...STREAM_BASE, ...CHANNELS }, nowTs: CLOCK, check: all(exits(1), has("stderr", "slack stream: --channel: channel not found: #nope")) },
  { name: "stream: auth.test fails", args: STREAM("--once"), env: BOT_ENV, fixtures: { "auth.test": { ok: false, error: "invalid_auth" } }, nowTs: CLOCK, check: all(exits(3), has("stderr", "slack stream: fatal: Slack error on auth.test: invalid_auth")) },
  { name: "stream: a fatal error while polling", args: STREAM("--once"), env: BOT_ENV, fixtures: { ...STREAM_BASE, "conversations.history": { ok: false, error: "token_revoked" } }, nowTs: CLOCK, check: all(exits(3), has("stderr", "slack stream: fatal: Slack error on conversations.history")) },
  {
    name: "stream: a channel that cannot be read is skipped",
    args: STREAM(...ONCE_SINCE), env: BOT_ENV, nowTs: CLOCK,
    fixtures: { ...STREAM_BASE, ...MESSAGES, "conversations.history": { __by: "channel", D00000001: { ok: false, error: "missing_scope" }, G00000001: { ok: false, error: "not_in_channel" }, "*": { ok: true, messages: [msg(at(100), "U00000001", "deploy")] } } },
    check: all(exits(0), has("stderr", "slack stream: skipping D00000001 (D00000001): Slack error on conversations.history"), has("stderr", "slack stream: skipping #mpdm-alice--bob-1 (G00000001)")),
  },
  { name: "stream: every channel fails", args: STREAM("--once"), env: BOT_ENV, fixtures: { ...STREAM_BASE, "conversations.history": { ok: false, error: "channel_not_found" } }, nowTs: CLOCK, check: all(exits(3), has("stderr", "every channel failed — nothing left to watch")) },
  {
    name: "stream: a missing scope lists type by type",
    args: STREAM(...ONCE_SINCE), env: BOT_ENV, nowTs: CLOCK,
    fixtures: { ...USERS, ...AUTH, ...MESSAGES, "users.conversations": { __by: "types", public_channel: { ok: true, channels: [{ id: "C00000001", name: "general" }], response_metadata: { next_cursor: "" } }, private_channel: { ok: false, error: "missing_scope" }, im: { ok: true, channels: [] }, mpim: { ok: false, error: "missing_scope" }, "*": { ok: false, error: "missing_scope" } } },
    check: has("stderr", "slack stream: no scope to list private_channel, mpim — watching the rest"),
  },
  {
    name: "stream: transient failures, retried, then given up (--once: 3)",
    args: STREAM("--once"), env: BOT_ENV, fixtures: { ...STREAM_BASE, "conversations.history": { __raw: "<html>" } }, nowTs: CLOCK,
    check: all(exits(3), has("stderr", "reconnecting in 2.0s (attempt 1/3)"), has("stderr", "giving up after 3 consecutive failures")),
  },
  {
    name: "stream: a failure, then it recovers",
    args: STREAM(...ONCE_SINCE), env: BOT_ENV, nowTs: CLOCK,
    fixtures: { ...STREAM_BASE, "conversations.history": { __sequence: [{ __raw: "<html>" }, { ok: true, messages: [msg(at(100), "U00000001", "deploy")] }] } },
    check: all(exits(0), has("stderr", "slack stream: recovered after 1 failed attempt(s)")),
  },
  {
    name: "stream: rate limited, it waits and goes on",
    args: STREAM(...ONCE_SINCE), env: BOT_ENV, nowTs: CLOCK,
    fixtures: { ...STREAM_BASE, ...MESSAGES, "conversations.history": { __by: "channel", C00000001: { __sequence: [{ __status: 429, __retryAfter: 1 }, { ok: true, messages: [msg(at(100), "U00000001", "deploy")] }] }, "*": { ok: true, messages: [] } } },
    check: has("stderr", "slack stream: rate limited — waiting 1s"),
  },
  { name: "stream: --interval that is not a duration", args: STREAM("--interval", "5"), nowTs: CLOCK, check: all(exits(1), has("stderr", "slack stream: Invalid --since format: \"5\"")) },
  { name: "stream: --since that is not a duration", args: STREAM("--since", "1 hour"), nowTs: CLOCK, check: exits(1) },
  { name: "stream: --reconcile that is not a duration", args: STREAM("--reconcile", "soon"), nowTs: CLOCK, check: exits(1) },
  { name: "stream: no token", args: STREAM("--once"), env: { SLACK_TOKEN: null }, nowTs: CLOCK, check: all(exits(1), has("stderr", "No Slack token found")) },
  {
    name: "stream --inbox: a match lands in the subscribing scope's inbox",
    args: STREAM(...ONCE_SINCE, "--inbox"), env: BOT_ENV, nowTs: CLOCK,
    fixtures: { ...STREAM_BASE, ...byChannel({ C00000001: [msg(at(600, 300), "U00000001", "deploy with the bot token xoxb-fake-bot in it", { files: [{}, {}] })] }) },
    files: {
      ".config/slack-hub/scopes": "{home}/work/.slack-hub\n{home}/lane/.slack-hub\n",
      "work/.slack-hub/settings.yml": "subscriptions:\n  general: {channel: C00000001}\n",
      "lane/.slack-hub/settings.yml": "auto_subscribe: [C00000001]\n",
    },
    check: all(exits(0), has("stderr", "slack stream: delivered C00000001:")),
  },
  // --grep is `new RegExp(grep, "i" or "")`, as JavaScriptCore reads and
  // runs it: its errors, Annex B, and -i's case folding past ASCII.
  ...([
    ["a**", "nothing to repeat"],
    ["(", "missing )"],
    ["[z-a]", "range out of order in character class"],
    ["x{2,1}", "numbers out of order in {} quantifier"],
    ["(?<n>x)(?<n>y)", "duplicate group specifier name"],
    ["(?<=a)+", "invalid quantifier"],
    ["\\k<n>(?<m>x)", "invalid \\k<> named backreference"],
    ["(?i-i:a)", "invalid regular expression modifier"],
  ] as const).map(([grep, why]): Case => ({ name: `stream: a --grep JavaScriptCore refuses: ${grep}`, args: ["stream", "-e", grep], nowTs: CLOCK, check: all(exits(1), has("stderr", `slack stream: Invalid regular expression: ${why}\n`), noRequests) })),
  ...([
    ["-i past ASCII: German", ["-e", "ärger", "-i"]],
    ["-i past ASCII: Japanese", ["-e", "デプロイ", "-i"]],
    ["-i past ASCII: Greek, a final sigma among them", ["-e", "σίσυφος", "-i"]],
    ["-i: the Turkish dotted and dotless i fold to nothing ASCII", ["-e", "istanbul|ıi", "-i"]],
    ["-i: a capital dotted I matches itself", ["-e", "İSTANBUL", "-i"]],
    ["-i: \\u and \\x escapes", ["-e", "\\u00e4rger|\\x44EPLOY \\u03a3", "-i"]],
    ["-i: a class of escapes and ranges", ["-e", "[\\u0391-\\u03a9]{7}|[ä-ö]rger", "-i"]],
    ["\\u{…} without the u flag is u repeated", ["-e", "^\\u{3}$"]],
    ["\\u{…} with -i", ["-e", "^\\u{3}$", "-i"]],
    ["(?i:…) modifiers, a backreference and Annex B's \\k", ["-e", "(?i:ärger) (m)\\1|\\k"]],
    ["the long s and the Kelvin sign are not s and k", ["-e", "^stream k$", "-i"]],
  ] as const).map(([what, grep]): Case => ({
    name: `stream --once ${what}`,
    args: ["stream", ...grep, ...ONCE_SINCE, "--json"], env: BOT_ENV, nowTs: CLOCK,
    fixtures: {
      ...STREAM_BASE,
      ...byChannel({ C00000001: ["ÄRGER mit dem DEPLOY Σ", "本番デプロイ完了", "ΣΊΣΥΦΟΣ", "İstanbul", "İSTANBUL", "uuu", "ÄrGeR mm", "k", "ſtream K", "\\k"].map((text, i) => msg(at(600, 100 + i), "U00000001", text)) }),
    },
  })),
  { name: "stream: -e given twice is one pattern, a,b", args: ["stream", "-e", "deploy", "-e", "nothing", ...ONCE_SINCE], env: BOT_ENV, fixtures: { ...STREAM_BASE, ...MESSAGES }, nowTs: CLOCK, check: exits(2) },
  { name: "stream: --interval given twice", args: STREAM("--interval", "1s", "--interval", "2s"), nowTs: CLOCK, check: all(exits(1), has("stderr", "slack stream: s.match is not a function."), noRequests) },
  { name: "stream: a state file JSON.parse refuses", args: STREAM("--once", "--state", "st/s.json"), env: BOT_ENV, fixtures: { ...STREAM_BASE, ...MESSAGES }, files: { "work/st/s.json": "{not json" }, nowTs: CLOCK, check: all(exits(3), has("stderr", "slack stream: fatal: state file st/s.json is unreadable (JSON Parse error: Expected '}'); move it aside to start fresh")) },
  { name: "stream: a state file that is empty", args: STREAM("--once", "--state", "st/s.json"), env: BOT_ENV, fixtures: { ...STREAM_BASE, ...MESSAGES }, files: { "work/st/s.json": "" }, nowTs: CLOCK, check: exits(3) },
  { name: "stream: a state file with fields of other shapes", args: STREAM(...ONCE_SINCE, "--state", "st/s.json"), env: BOT_ENV, fixtures: { ...STREAM_BASE, ...MESSAGES }, files: { "work/st/s.json": JSON.stringify({ version: 1, identity: "U00000009", channels: {}, "10": "first", relay: null }) }, nowTs: CLOCK, check: exits(0) },
  {
    name: "stream (polling) until SIGTERM: the warning, the matches, the state saved",
    args: STREAM("-i", "--since", "1h", "--interval", "10m", "--thread-scan", "1h"), env: BOT_ENV, nowTs: CLOCK, fixtures: { ...STREAM_BASE, ...MESSAGES },
    stop: { signal: "SIGTERM", when: "DEPLOY in caps", after: 1000 },
    check: all(exits(0), has("stderr", "slack stream: WARNING: polling mode (SLACK_RELAY_URL / SLACK_RELAY_TOKEN not set)")),
  },
  {
    name: "stream (polling) until SIGINT, --no-relay",
    args: STREAM("-i", "--since", "1h", "--no-relay", "--calls-per-min", "0"), env: BOT_ENV, nowTs: CLOCK, fixtures: { ...STREAM_BASE, ...MESSAGES },
    stop: { signal: "SIGINT", when: "DEPLOY in caps", after: 1000 },
    check: all(exits(0), has("stderr", "polling mode (--no-relay)")),
  },
  {
    name: "stream --as-user with a relay configured polls, and says why",
    args: STREAM("--as-user", ...ONCE_SINCE), env: { ...BOT_ENV, SLACK_RELAY_URL: "{mock}", SLACK_RELAY_TOKEN: "relay-secret" }, nowTs: CLOCK, fixtures: { ...STREAM_BASE, ...MESSAGES },
    check: has("stderr", "relay not used with --as-user"),
  },
];

// The relay: a WebSocket on /ws, else SSE on /stream (tests/mock.ts).
const RELAY_ENV = { ...BOT_ENV, SLACK_RELAY_URL: "{mock}", SLACK_RELAY_TOKEN: "relay-secret" };
const HELLO = { type: "hello", seq: 5, gap: false, retention_sec: 3600, epoch: "e1" };
const bell = (seq: number, b: Record<string, unknown>) => ({ type: "bell", seq, bell: b });
const BELL_MSG = (ts: string, text: string, extra: Record<string, unknown> = {}): InlineFixtures => ({
  "conversations.replies": { __by: "ts", [ts]: { ok: true, messages: [msg(ts, "U00000001", text, extra)] }, "*": { ok: true, messages: [] } },
});
const RELAYED = ["stream", "-e", "deploy", "--interval", "1h", "--reconcile", "1h"];

const RELAY_CASES: Case[] = [
  {
    name: "stream over the relay's WebSocket: a bell read and printed, acked",
    args: RELAYED, env: RELAY_ENV, nowTs: CLOCK,
    fixtures: { ...STREAM_BASE, ...MESSAGES, ...BELL_MSG(LATER(100), "deploy via relay"), ws: { __ws: { steps: [{ wait: 300 }, { send: HELLO }, { send: bell(6, { channel: "C00000001", ts: LATER(100) }) }, { until: "ack" }] } } },
    stop: { signal: "SIGTERM", when: "deploy via relay", after: 1500 },
    check: all(exits(0), has("stderr", "slack stream: relay connected (websocket) — polling every 3600s as a safety net"), (o) => expect(o.sockets[0]?.received).toEqual(['{"type":"ack","seq":6}'])),
  },
  {
    name: "stream over the relay: reactions, our own posts, other channels, a reply",
    args: [...RELAYED, "--reactions", "--channel", "C00000001", "--channel", "D00000001"], env: RELAY_ENV, nowTs: CLOCK,
    fixtures: {
      ...STREAM_BASE, ...MESSAGES,
      "conversations.info": { __by: "channel", C00000001: { ok: true, channel: { id: "C00000001", name: "general" } }, D00000001: { ok: true, channel: { id: "D00000001", is_im: true, user: "U00000002" } } },
      "conversations.replies": { __by: "ts", [LATER(1)]: { ok: true, messages: [msg(LATER(1), "U00000002", "root"), msg(LATER(3), "U00000003", "deploy reply", { thread_ts: LATER(1) })] }, "*": { ok: true, messages: [] } },
      ws: { __ws: { steps: [{ wait: 300 }, { send: HELLO }, { send: bell(6, { channel: "C00000001", ts: "1700000000.000100", kind: "reaction", user: "U00000002" }) }, { send: bell(7, { channel: "C00000001", ts: "1700000000.000100", kind: "reaction", user: "U00000009" }) }, { send: bell(8, { channel: "C00000001", ts: LATER(2), self: "U00000009" }) }, { send: bell(9, { channel: "C00000002", ts: LATER(2) }) }, { send: bell(10, { channel: "C00000001", ts: LATER(3), thread_ts: LATER(1) }) }, { until: "ack" }] } },
    },
    stop: { signal: "SIGTERM", when: "deploy reply", after: 1500 },
    check: all(has("stdout", "reaction  C00000001  1700000000.000100  by U00000002\n"), has("stdout", ": deploy reply")),
  },
  {
    name: "stream over the relay: --json reactions",
    args: [...RELAYED, "--reactions", "--json"], env: RELAY_ENV, nowTs: CLOCK,
    fixtures: { ...STREAM_BASE, ...MESSAGES, ws: { __ws: { steps: [{ wait: 300 }, { send: HELLO }, { send: bell(6, { channel: "C00000001", ts: "1700000000.000100", kind: "reaction", user: "U00000002" }) }, { send: bell(7, { channel: "C00000001", kind: "reaction" }) }, { until: "ack" }] } } },
    stop: { signal: "SIGTERM", when: '"user":{"id":""}', after: 1500 },
  },
  {
    name: "stream over the relay: a refused WebSocket falls back to SSE",
    args: RELAYED, env: RELAY_ENV, nowTs: CLOCK,
    fixtures: {
      ...STREAM_BASE, ...MESSAGES, ...BELL_MSG(LATER(100), "deploy via sse"),
      ws: { __ws: { refuse: 404 } },
      stream: { __sse: { steps: [{ wait: 300 }, { send: `: keepalive\r\n\r\nevent: hello\r\ndata: ${JSON.stringify({ seq: 2, gap: false, retention_sec: 60 })}\r\n\r\n` }, { send: `id: 3\nevent: bell\ndata: ${JSON.stringify({ channel: "C00000001", ts: LATER(100) })}\n\n` }] } },
    },
    stop: { signal: "SIGTERM", when: "deploy via sse", after: 1000 },
    check: all(has("stderr", "relay connected (sse)"), (o) => expect(o.sockets.map((k) => k.kind)).toEqual(["ws", "sse"])),
  },
  {
    name: "stream over the relay: SLACK_RELAY_TRANSPORT=sse, resuming from the saved point",
    args: [...RELAYED, "--state", "s.json"], env: { ...RELAY_ENV, SLACK_RELAY_TRANSPORT: "sse" }, nowTs: CLOCK,
    files: { "work/s.json": JSON.stringify({ version: 1, identity: "U00000009", channels: {}, relay: { url: "{mock}", seq: 41, epoch: "a b/c" } }) },
    fixtures: { ...STREAM_BASE, ...MESSAGES, stream: { __sse: { steps: [{ wait: 500 }, { send: `event: hello\ndata: ${JSON.stringify({ seq: 41, gap: false, retention_sec: 60, epoch: "a b/c" })}\n\n` }] } } },
    stop: { signal: "SIGTERM", when: "relay connected", after: 1000 },
    check: (o) => expect(o.sockets).toMatchObject([{ kind: "sse", params: { after: "41", epoch: "a b/c" } }]),
  },
  {
    name: "stream over the relay: a token the relay refuses disables it",
    args: RELAYED, env: RELAY_ENV, nowTs: CLOCK,
    fixtures: { ...STREAM_BASE, ...MESSAGES, ws: { __ws: { refuse: 401 } }, stream: { __sse: { status: 401 } } },
    stop: { signal: "SIGTERM", when: "relay disabled", after: 1000 },
    check: has("stderr", "slack stream: relay disabled for this run: relay rejected the token (401) — check SLACK_RELAY_TOKEN"),
  },
  {
    name: "stream over the relay: an abnormal close, then a reconnect",
    args: RELAYED, env: RELAY_ENV, nowTs: CLOCK,
    fixtures: { ...STREAM_BASE, ...MESSAGES, ws: { __ws: [{ steps: [{ wait: 300 }, { send: HELLO }, { wait: 200 }, { close: 4008, reason: "overflow" }] }, { steps: [{ send: { ...HELLO, seq: 6 } }, { send: bell(7, { channel: "C00000001", ts: LATER(100) }) }] }] }, ...BELL_MSG(LATER(100), "deploy after reconnect") },
    stop: { signal: "SIGTERM", when: "deploy after reconnect", after: 1500 },
    check: has("stderr", "slack stream: relay unavailable (relay: WebSocket closed (4008 overflow)) — polling every 3600s"),
  },
  // Versions: the client's in the query; the relay's in its hello, a notice
  // once per connection when the protocols differ (sdk/client.ts relayNotice).
  {
    name: "stream over the relay: a relay on another protocol says which side to update, once per connection",
    args: RELAYED, env: RELAY_ENV, nowTs: CLOCK,
    fixtures: {
      ...STREAM_BASE, ...MESSAGES, ...BELL_MSG(LATER(100), "deploy after reconnect"),
      ws: { __ws: [{ steps: [{ wait: 300 }, { send: { ...HELLO, version: "99.0.0", protocol: 2 } }, { wait: 200 }, { close: 4008, reason: "overflow" }] }, { steps: [{ send: { ...HELLO, seq: 6, version: "99.0.0", protocol: 2 } }, { send: bell(7, { channel: "C00000001", ts: LATER(100) }) }] }] },
    },
    stop: { signal: "SIGTERM", when: "deploy after reconnect", after: 1500 },
    check: all(
      has("stderr", `slack stream: the relay (slack-hub 99.0.0) speaks relay protocol 2, this slack-hub ${VERSION} speaks 1 — update this one: slack upgrade\n`),
      (o) => expect(o.stderr.split("speaks relay protocol 2").length).toBe(3),
      (o) => expect(o.sockets.map((k) => k.params)).toEqual([{ after: "0", version: VERSION, protocol: "1" }, { after: "5", epoch: "e1", version: VERSION, protocol: "1" }]),
    ),
  },
  {
    name: "stream over the relay's SSE: a relay on this protocol says nothing more",
    args: RELAYED, env: { ...RELAY_ENV, SLACK_RELAY_TRANSPORT: "sse" }, nowTs: CLOCK,
    fixtures: { ...STREAM_BASE, ...MESSAGES, stream: { __sse: { steps: [{ wait: 300 }, { send: `event: hello\ndata: ${JSON.stringify({ seq: 2, gap: false, retention_sec: 60, version: "0.0.1", protocol: 1 })}\n\n` }] } } },
    stop: { signal: "SIGTERM", when: "relay connected", after: 1000 },
    check: all(has("stderr", "relay connected (sse)"), (o) => expect(o.stderr).not.toContain("relay protocol"), (o) => expect(o.sockets[0]?.params).toEqual({ after: "0", version: VERSION, protocol: "1" })),
  },
  {
    name: "stream over the relay's SSE: another protocol, and a version that does not read as one",
    args: RELAYED, env: { ...RELAY_ENV, SLACK_RELAY_TRANSPORT: "sse" }, nowTs: CLOCK,
    fixtures: { ...STREAM_BASE, ...MESSAGES, stream: { __sse: { steps: [{ wait: 300 }, { send: `event: hello\ndata: ${JSON.stringify({ seq: 2, gap: false, retention_sec: 60, version: "\u001b[2J", protocol: 3.0 })}\n\n` }] } } },
    stop: { signal: "SIGTERM", when: "relay protocol", after: 500 },
    check: has("stderr", `slack stream: the relay speaks relay protocol 3, this slack-hub ${VERSION} speaks 1 — update this one: slack upgrade\n`),
  },
  // The poll waits for a message to settle (now − 5 s); a bell's is printed
  // whatever its time, so a ts past what toISOString writes in four digits
  // (or past what a Date holds) reaches humanLine here.
  {
    name: "stream over the relay: a message from past the year 9999",
    args: RELAYED, env: RELAY_ENV, nowTs: CLOCK,
    fixtures: { ...STREAM_BASE, ...MESSAGES, ...BELL_MSG("300000000000.000100", "deploy far ahead"), ws: { __ws: { steps: [{ wait: 300 }, { send: HELLO }, { send: bell(6, { channel: "C00000001", ts: "300000000000.000100" }) }, { until: "ack" }] } } },
    stop: { signal: "SIGTERM", when: "deploy far ahead", after: 1000 },
    check: has("stdout", "+011476-"),
  },
  {
    name: "stream over the relay: a message past what a Date holds",
    args: RELAYED, env: RELAY_ENV, nowTs: CLOCK,
    fixtures: { ...STREAM_BASE, ...MESSAGES, ...BELL_MSG("99999999999999.000100", "deploy out of range"), ws: { __ws: { steps: [{ wait: 300 }, { send: HELLO }, { send: bell(6, { channel: "C00000001", ts: "99999999999999.000100" }) }] } } },
    stop: { signal: "SIGTERM", when: "(Invalid Date) — retrying", after: 500 },
    check: has("stderr", "slack stream: relay bell for C00000001 failed (Invalid Date) — retrying"),
  },
  {
    name: "stream over the relay: a hello with a gap polls again",
    args: [...RELAYED, "--since", "1h"], env: RELAY_ENV, nowTs: CLOCK,
    fixtures: { ...STREAM_BASE, ...MESSAGES, ws: { __ws: { steps: [{ wait: 500 }, { send: { ...HELLO, gap: true } }, { wait: 500 }, { send: "pong" }, { send: bell(6, { channel: "C00000001", ts: LATER(100) }) }] } }, ...BELL_MSG(LATER(100), "deploy after the gap") },
    stop: { signal: "SIGTERM", when: "deploy after the gap", after: 1500 },
  },
];

const WATCH_ROOT = "1700000000.000100";
const WATCH_LINK = `https://acme.slack.com/archives/C00000001/p${at(200, 100).replace(".", "")}?thread_ts=${WATCH_ROOT}&cid=C00000001`;
const WATCH_STATE_KEY = createHash("sha256")
  .update(JSON.stringify(["https://acme.slack.com/", "U00000009", "C00000001", WATCH_ROOT, "^ready$"]))
  .digest("hex").slice(0, 16);
const WATCH_INFO: InlineFixtures = {
  "conversations.info": {
    __by: "channel",
    C00000001: { ok: true, channel: { id: "C00000001", name: "general", is_member: true } },
    C00000003: { ok: true, channel: { id: "C00000003", name: "board", is_member: true } },
    D00000001: { ok: true, channel: { id: "D00000001", is_im: true, user: "U00000002" } },
    G00000001: { ok: true, channel: { id: "G00000001", name: "mpdm-alice--bob-1", is_mpim: true } },
    G00000002: { ok: true, channel: { id: "G00000002", name: "secret-group", is_group: true } },
  },
};
const WATCH_REPLIES: InlineFixtures = {
  "conversations.replies": {
    __by: "ts",
    [WATCH_ROOT]: {
      ok: true,
      messages: [
        msg(WATCH_ROOT, "U00000001", "ready root (never emitted)"),
        msg(at(300, 100), "U00000001", "not ready", { thread_ts: WATCH_ROOT }),
        msg(at(200, 100), "U00000002", "ready", { thread_ts: WATCH_ROOT }),
        msg(at(150, 100), "U00000009", "ready by me (never emitted)", { thread_ts: WATCH_ROOT }),
      ],
    },
    "1700000000.000300": {
      ok: true,
      messages: [
        msg("1700000000.000300", "U00000001", "board root"),
        msg(at(200, 100), "U00000001", "board reply", { thread_ts: "1700000000.000300" }),
      ],
    },
    "*": { ok: true, messages: [] },
  },
};
const WATCH_BASE: InlineFixtures = { ...USERS, ...AUTH, ...WATCH_INFO, ...WATCH_REPLIES, ...MESSAGES };

const WATCH_CASES: Case[] = [
  {
    name: "watch --once: thread reply permalink, JSONL, filtered (root outside 3d window)",
    args: ["watch", WATCH_LINK, "--filter", "^ready$", "--format", "jsonl", "--since", "1h", "--once"],
    fixtures: WATCH_BASE, nowTs: CLOCK,
    check: all(exits(0), has("stdout", '"type":"reply"'), has("stdout", '"text":"ready"'), has("stdout", `"thread_ts":"${WATCH_ROOT}"`)),
  },
  {
    name: "watch --once: #channel:ts, --format text",
    args: ["watch", `#general:${WATCH_ROOT}`, "--filter", "ready", "--format", "text", "--since", "1h", "--once"],
    fixtures: { ...WATCH_BASE, "conversations.list": { ok: true, channels: [{ id: "C00000001", name: "general" }] } }, nowTs: CLOCK,
    check: all(exits(0), has("stdout", "#general  ↳ @Bob Example: ready")),
  },
  {
    name: "watch --once: no matches exits 2",
    args: ["watch", WATCH_LINK, "--filter", "^never$", "--since", "1h", "--once"],
    fixtures: WATCH_BASE, nowTs: CLOCK,
    check: all(exits(2), has("stderr", "slack stream: no matches in 1 channel(s)")),
  },
  { name: "watch: a --filter JavaScriptCore refuses", args: ["watch", "D00000001", "--filter", "a**"], fixtures: WATCH_BASE, nowTs: CLOCK, check: all(exits(1), has("stderr", "Invalid regular expression: nothing to repeat\n"), noRequests) },
  { name: "watch --once: \\u{…} without the u flag is u repeated", args: ["watch", "D00000001", "--filter", "\\u{2}", "--since", "1h", "--once"], fixtures: { ...WATCH_BASE, ...byChannel({ D00000001: [msg(at(500, 100), "U00000002", "uu")] }) }, nowTs: CLOCK, check: exits(0) },
  { name: "watch: --since given twice", args: ["watch", "D00000001", "--since", "1m", "--since", "2m"], fixtures: WATCH_BASE, nowTs: CLOCK, check: all(exits(1), has("stderr", "s.match is not a function."), noRequests) },
  {
    name: "watch --once: existing DM by id",
    args: ["watch", "D00000001", "--filter", "deploy", "--since", "1h", "--once"],
    fixtures: WATCH_BASE, nowTs: CLOCK,
    check: all(exits(0), has("stdout", '"text":"can you deploy?"')),
  },
  {
    name: "watch --once: existing MPIM by id",
    args: ["watch", "G00000001", "--filter", "DEPLOY", "--since", "1h", "--once"],
    fixtures: WATCH_BASE, nowTs: CLOCK,
    check: all(exits(0), has("stdout", '"text":"DEPLOY in caps"')),
  },
  {
    name: "watch: rejects public channel without thread",
    args: ["watch", "C00000001", "--once"],
    fixtures: WATCH_BASE,
    check: all(exits(1), has("stderr", "watch requires a thread permalink or an existing DM"), noRequests),
  },
  {
    name: "watch: rejects private group channel (G-id, not mpim)",
    args: ["watch", "G00000002", "--once"],
    fixtures: WATCH_BASE,
    check: all(exits(1), has("stderr", "watch requires a thread permalink or an existing DM"), calls("conversations.info")),
  },
  {
    name: "watch: @me refuses to open a new DM when none exists",
    args: ["watch", "@me", "--once"],
    fixtures: { ...WATCH_BASE, "conversations.list": { ok: true, channels: [] } },
    check: all(exits(1), has("stderr", "No existing DM with U00000009. Open it once in Slack first."), calls("auth.test", "conversations.list")),
  },
  {
    name: "watch --once: @me uses an existing DM",
    args: ["watch", "@me", "--since", "1h", "--once"],
    fixtures: { ...WATCH_BASE, "conversations.list": { ok: true, channels: [{ id: "D00000001", user: "U00000009" }] } }, nowTs: CLOCK,
    check: all(exits(0), has("stdout", '"text":"can you deploy?"')),
  },
  {
    name: "watch --once: scope alias with thread_ts",
    args: ["watch", "board", "--since", "1h", "--once"],
    files: SCOPE_ALIAS, fixtures: WATCH_BASE, nowTs: CLOCK,
    check: all(exits(0), has("stdout", '"text":"board reply"')),
  },
  {
    name: "watch --once: invalid --since exits 1 with bare message",
    args: ["watch", "D00000001", "--since", "bogus", "--once"],
    fixtures: WATCH_BASE,
    check: all(exits(1), has("stderr", 'Invalid --since format: "bogus"'), noRequests),
  },
  {
    name: "watch --once: saved thread cursor resumes without re-emitting past replies",
    args: ["watch", WATCH_LINK, "--filter", "^ready$", "--once"],
    files: { [`.local/state/slack-hub/watch/${WATCH_STATE_KEY}.json`]: JSON.stringify({ version: 1, identity: "U00000009", channels: { C00000001: { since: at(3000), cursor: at(3000), threads: { [WATCH_ROOT]: at(200, 100) } } } }) },
    fixtures: WATCH_BASE, nowTs: CLOCK,
    check: all(exits(2), has("stderr", "slack stream: no matches in 1 channel(s)")),
  },
  {
    name: "watch --once: XDG_STATE_HOME and legacy slack-term state dir",
    args: ["watch", WATCH_LINK, "--filter", "^ready$", "--since", "1h", "--once"],
    env: { XDG_STATE_HOME: "{home}/xdg" }, files: { "xdg/slack-term/": "" }, fixtures: WATCH_BASE, nowTs: CLOCK,
    check: exits(0),
  },
  {
    name: "watch (polling) until SIGTERM: warns no relay configured and saves state",
    args: ["watch", WATCH_LINK, "--filter", "^ready$", "--since", "1h"],
    fixtures: WATCH_BASE, nowTs: CLOCK,
    stop: { signal: "SIGTERM", when: '"text":"ready"', after: 1000 },
    check: all(exits(0), has("stderr", "slack stream: WARNING: polling mode (no relay configured)")),
  },
  {
    name: "watch over the relay's WebSocket: thread watch ignores other threads and delivers matching reply",
    args: ["watch", WATCH_LINK, "--filter", "via relay"],
    env: { SLACK_RELAY_URL: "{mock}", SLACK_RELAY_TOKEN: "relay-secret" }, nowTs: CLOCK,
    fixtures: {
      ...WATCH_BASE,
      "conversations.replies": {
        __by: "ts",
        [WATCH_ROOT]: { ok: true, messages: [msg(WATCH_ROOT, "U00000001", "root"), msg(LATER(100), "U00000002", "reply via relay", { thread_ts: WATCH_ROOT })] },
        "*": { ok: true, messages: [] },
      },
      ws: {
        __ws: {
          steps: [
            { wait: 300 },
            { send: HELLO },
            { send: bell(6, { channel: "C00000001", ts: LATER(90), thread_ts: "1700000000.999999" }) },
            // Both clients batch acknowledgements for 100 ms. Wait for the
            // unrelated bell's acknowledgement before sending the matching
            // reply so the result is independent of the runner's timing.
            { until: '{"type":"ack","seq":6}' },
            { send: bell(7, { channel: "C00000001", ts: LATER(100), thread_ts: WATCH_ROOT }) },
            { until: '{"type":"ack","seq":7}' },
          ],
        },
      },
    },
    stop: { signal: "SIGTERM", when: "reply via relay", after: 1500 },
    check: all(
      exits(0),
      has("stderr", "slack stream: relay connected (websocket) — polling every 300s as a safety net"),
      has("stdout", '"text":"reply via relay"'),
      (o) => {
        const threads = o.requests.filter((r) => r.method === "conversations.replies").map((r) => r.params.ts);
        expect(threads).toContain(WATCH_ROOT);
        expect(threads).not.toContain("1700000000.999999");
        expect(o.sockets[0]?.received).toEqual(['{"type":"ack","seq":6}', '{"type":"ack","seq":7}']);
      },
    ),
  },
  {
    name: "watch over the relay's WebSocket: DM watch with --as-user still connects relay",
    args: ["watch", "D00000001", "--as-user"],
    env: { SLACK_RELAY_URL: "{mock}", SLACK_RELAY_TOKEN: "relay-secret" }, nowTs: CLOCK,
    fixtures: {
      ...WATCH_BASE,
      ...BELL_MSG(LATER(100), "dm via relay"),
      ws: { __ws: { steps: [{ wait: 300 }, { send: HELLO }, { send: bell(6, { channel: "D00000001", ts: LATER(100) }) }, { until: "ack" }] } },
    },
    stop: { signal: "SIGTERM", when: "dm via relay", after: 1500 },
    check: all(exits(0), has("stderr", "relay connected (websocket)"), has("stdout", '"text":"dm via relay"')),
  },
];

// ─────────────────────────────── the binary's own words ───────────────────────────────

// What the binary answers where the TypeScript's answer is bun's: a delay
// setTimeout cannot take (bun warns with its pid, then waits 1 ms), and a
// .slack-hub/ file bun's YAML reader words the error of.
const NATIVE: NativeCase[] = [
  {
    name: "stream: an --interval past setTimeout's range is warned about, as bun does",
    args: ["stream", "-e", "x", "--interval", "30d"], env: BOT_ENV, nowTs: CLOCK, fixtures: { ...STREAM_BASE, ...MESSAGES },
    stop: { signal: "SIGTERM", when: "Timeout duration was set to 1.", after: 300 },
    expect: (o) => {
      expect(o.exit).toBe(0);
      expect(o.stderr).toMatch(/\n\(node:\d+\) TimeoutOverflowWarning: \d+ does not fit into a 32-bit signed integer\.\nTimeout duration was set to 1\.\n\(Use `bun --trace-warnings \.\.\.` to show where the warning was created\)\n/);
    },
  },
  {
    name: "tail: a negative --interval is warned about once, as bun does",
    args: [...TAIL, "--interval", "-1", "--exit-on-message"],
    fixtures: { ...GENERAL, ...history(SEED, [], [], [msg("1700000000.000300", "U00000002", "hi")]) },
    expect: (o) => {
      expect(o.exit).toBe(0);
      expect(o.stdout).toContain("@bob:  hi");
      expect(o.stderr).toMatch(/^\(node:\d+\) TimeoutNegativeWarning: -1 is a negative number\.\nTimeout duration was set to 1\.\n\(Use `bun --trace-warnings \.\.\.` to show where the warning was created\)\n$/);
    },
  },
  {
    name: "stream --inbox: a settings.yml that cannot be read, delivery fails and the stream goes on",
    args: STREAM(...ONCE_SINCE, "--inbox"), env: BOT_ENV, nowTs: CLOCK,
    fixtures: { ...STREAM_BASE, ...byChannel({ C00000001: [msg(at(600, 300), "U00000001", "deploy now")] }) },
    files: {
      ".config/slack-hub/scopes": "{home}/work/.slack-hub\n{home}/lane/.slack-hub\n",
      "work/.slack-hub/settings.yml": "subscriptions:\n  general: {channel: C00000001}\n",
      "lane/.slack-hub/settings.yml": "auto_subscribe: [C00000001\n",
    },
    expect: (o) => {
      expect(o.exit).toBe(0);
      expect(o.stdout).toContain("@Alice: deploy now");
      expect(o.stderr).toContain("slack stream: inbox delivery failed: ");
    },
  },
];

// main's diagnostics hold here too: SLACK_HUB_TIMING's lines (the exit
// line also when SIGINT ends `tail`), tok()'s note and the token's source in
// an auth failure, the read cache (users.info once per person a minute).
const PROFILES = { ".config/slack-cli/profiles.json": JSON.stringify({ profiles: { acme: { token: "xoxp-acme", team: "Acme" } } }) };
const MAIN_CASES: Case[] = [
  { name: "tail: SLACK_HUB_TIMING", args: [...TAIL, "--exit-on-message"], env: { SLACK_HUB_TIMING: "1" }, fixtures: { ...GENERAL, ...history(SEED, [msg("1700000000.000300", "U00000001", "hi")]) }, check: all(exits(0), has("stderr", "slack-hub timing: <s>s exit\n"), has("stderr", "conversations.history 200 <ms>ms")) },
  { name: "tail: SLACK_HUB_TIMING, SIGINT", args: [...TAIL], env: { SLACK_HUB_TIMING: "1" }, fixtures: { ...GENERAL, ...history(SEED, [msg("1700000000.000300", "U00000002", "one")]) }, stop: { signal: "SIGINT", when: "@bob:  one", after: 500 }, check: all(exits(0), has("stderr", "slack-hub timing: <s>s exit\n")) },
  { name: "tail: SLACK_TOKEN over profiles.json, the note", args: [...TAIL, ...ONCE], files: PROFILES, fixtures: { ...GENERAL, ...history(SEED, []) }, check: has("stderr", "note: using SLACK_TOKEN, which overrides profiles.json (acme)") },
  { name: "tail: an auth failure names the token's source", args: [...TAIL, ...ONCE], fixtures: { ...GENERAL, "conversations.history": { ok: false, error: "invalid_auth" } }, check: has("stderr", "invalid_auth (token from SLACK_TOKEN)") },
  { name: "stream --once as the user: the note", args: STREAM(...ONCE_SINCE), files: PROFILES, fixtures: { ...STREAM_BASE, ...MESSAGES }, nowTs: CLOCK, check: has("stderr", "note: using SLACK_TOKEN, which overrides profiles.json (acme)") },
  { name: "stream --once as the bot: no tok(), no note", args: STREAM(...ONCE_SINCE), env: BOT_ENV, files: PROFILES, fixtures: { ...STREAM_BASE, ...MESSAGES }, nowTs: CLOCK, check: (o) => expect(o.stderr).not.toContain("note:") },
  { name: "stream --once: SLACK_HUB_TIMING", args: STREAM(...ONCE_SINCE), env: { ...BOT_ENV, SLACK_HUB_TIMING: "1" }, fixtures: { ...STREAM_BASE, ...MESSAGES }, nowTs: CLOCK, check: has("stderr", "slack-hub timing: <s>s exit\n") },
  { name: "watch --once: SLACK_TOKEN over profiles.json, the note", args: ["watch", WATCH_LINK, "--filter", "^ready$", "--since", "1h", "--once"], files: PROFILES, fixtures: WATCH_BASE, nowTs: CLOCK, check: has("stderr", "note: using SLACK_TOKEN, which overrides profiles.json (acme)") },
  { name: "watch --once: SLACK_HUB_TIMING", args: ["watch", WATCH_LINK, "--filter", "^ready$", "--since", "1h", "--once"], env: { SLACK_HUB_TIMING: "1" }, fixtures: WATCH_BASE, nowTs: CLOCK, check: has("stderr", "slack-hub timing: <s>s exit\n") },
];

parity("parity: main's diagnostics in the realtime commands", MAIN_CASES);
parity("parity: agent status", AGENT_STATUS);
parity("parity: agent run", AGENT_RUN);
parity("parity: inbox listen", INBOX_LISTEN);
parity("parity: tail", TAIL_CASES);
parity("parity: tail over RTM", RTM_CASES);
/** bun 1.4 on Windows: mkdirSync(".", { recursive: true }) throws EEXIST, so
 *  a `--state` in the working directory itself is a fatal error there, for
 *  the TypeScript as for the binary (rs/src/stream.rs mkdir_p). Such a case
 *  is compared without its check there; its lock is tried in a folder. */
const stateInCwd = (c: Case): Case => (WIN && c.args.includes("s.json") ? withoutCheck(c) : c);
const LOCKS_IN_A_FOLDER: Case[] = WIN ? [
  { name: "stream --once: a state file in a folder in use by a live stream", args: STREAM("--once", "--state", "st/s.json"), env: BOT_ENV, fixtures: { ...STREAM_BASE, ...MESSAGES }, files: { "work/st/s.json.lock": `${process.pid}\n` }, nowTs: CLOCK, check: all(exits(3), has("stderr", `another slack stream (pid ${process.pid}) already uses st/s.json`)) },
  { name: "stream --once: a stale lock in a folder is taken over", args: STREAM(...ONCE_SINCE, "--state", "st/s.json"), env: BOT_ENV, fixtures: { ...STREAM_BASE, ...MESSAGES }, files: { "work/st/s.json.lock": String(spawnSync("cmd", ["/c", "exit 0"]).pid) }, nowTs: CLOCK, check: exits(0) },
] : [];
parity("parity: stream", [...STREAM_CASES.map(stateInCwd), ...LOCKS_IN_A_FOLDER]);
parity("parity: stream over the relay", RELAY_CASES);
parity("parity: watch", WATCH_CASES);
native("native: long-running commands where the TypeScript's answer is bun's", NATIVE);

// The table -i is matched from (rs/src/icase.rs) is what this bun's RegExp says.
describe("parity: tables recorded from bun (realtime)", () => {
  test("rs/icase.gen.mjs --check", { timeout: 180_000 }, () => {
    const r = spawnSync(process.execPath, [join(ROOT, "rs", "icase.gen.mjs"), "--check"], { encoding: "utf8" });
    expect({ status: r.status, stderr: r.status === 0 ? "" : r.stderr }).toEqual({ status: 0, stderr: "" });
  });
});
