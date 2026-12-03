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
import { all, exits, has, parity, type Case, type InlineFixtures, type Outcome } from "./runner.ts";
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

parity("parity: agent status", AGENT_STATUS);
parity("parity: agent run", AGENT_RUN);
parity("parity: inbox listen", INBOX_LISTEN);
