// Parity for the long-running commands — `agent status|run`, `inbox listen`,
// `tail`, `stream` — served by the Rust binary (rs/src/agent.rs, inbox.rs,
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
import { AUTH, USERS, all, exits, has, parity, type Case, type InlineFixtures, type Outcome } from "./runner.ts";
import { expect } from "../harness.ts";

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
  { name: "agent run: the command's exit code", args: [...RUN, "--", "sh", "-c", "echo out; echo err >&2; exit 3"], env: BOT, fixtures: OK, check: all(exits(3), has("stdout", "out\n"), calls("agents.sessions.setStatus", "agents.sessions.setStatus")) },
  { name: "agent run: --close, --title", args: [...RUN, "--close", "--title", "build", "--", "true"], env: BOT, fixtures: OK, check: all(exits(0), calls("agents.sessions.setStatus", "agents.sessions.rename", "agents.sessions.setStatus")) },
  { name: "agent run: the command's own -- and options", args: [...RUN, "--", "sh", "-c", "echo \"$@\"", "x", "--", "--help", "-1"], env: BOT, fixtures: OK, check: has("stdout", "-- --help -1") },
  { name: "agent run: a command that is not there", args: [...RUN, "--", "no-such-command-p15"], env: BOT, fixtures: OK, check: all(exits(127), has("stderr", "agent: could not start command")) },
  { name: "agent run: a command that is not executable", args: [...RUN, "--", "/etc/passwd"], env: BOT, fixtures: OK, check: exits(127) },
  { name: "agent run: killed by a signal of its own", args: [...RUN, "--", "sh", "-c", "kill -TERM $$"], env: BOT, fixtures: OK, check: exits(143) },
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
    name: "agent run: a heartbeat every second",
    args: [...RUN, "--every", "1", "--", "sh", "-c", "sleep 2.5"], env: BOT, fixtures: OK,
    check: calls(...Array(4).fill("agents.sessions.setStatus")),
  },
  {
    name: "agent run: a failed heartbeat is retried on the next tick",
    args: [...RUN, "--every", "1", "--", "sh", "-c", "sleep 2.5"], env: BOT,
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
    stop: { signal: "SIGINT", when: "@bob:  one", after: 100 },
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
    stop: { signal: "SIGINT", when: "switching to polling", after: 300 },
    check: all(exits(0), has("stderr", "Connected via RTM (experimental).\n"), has("stdout", "↳ @deploy-bot:  bot\n  lines")),
  },
  {
    name: "tail over RTM: SIGINT while connected",
    args: ["tail", "#general"], env: RTM_ENV,
    fixtures: RTM_SOCKET({ send: { type: "message", channel: "C00000002", ts: "1700000000.000300", user: "U00000002", text: "live" } }),
    stop: { signal: "SIGINT", when: "live", after: 100 },
    check: exits(0),
  },
  {
    name: "tail over RTM: a connection that is refused, three times",
    args: ["tail", "#general"], env: RTM_ENV,
    fixtures: { ...RTM_SOCKET(), rtm: { __ws: { refuse: 403 } } },
    stop: { signal: "SIGINT", when: "switching to polling", after: 300 },
  },
  {
    name: "tail over RTM: client.boot fails",
    args: ["tail", "#general"], env: RTM_ENV,
    fixtures: { ...RTM_SOCKET(), "client.boot": { ok: false, error: "invalid_auth" } },
    stop: { signal: "SIGINT", when: "switching to polling", after: 300 },
  },
  { name: "tail: --no-rtm with a desktop token polls", args: ["tail", "#general", "--no-rtm", ...ONCE], env: RTM_ENV, fixtures: RTM_SOCKET() },
  { name: "tail: --since with a desktop token polls", args: ["tail", "#general", "--since", "1m", ...ONCE], env: RTM_ENV, fixtures: RTM_SOCKET(), nowTs: [60] },
];

parity("parity: agent status", AGENT_STATUS);
parity("parity: agent run", AGENT_RUN);
parity("parity: inbox listen", INBOX_LISTEN);
parity("parity: tail", TAIL_CASES);
parity("parity: tail over RTM", RTM_CASES);
