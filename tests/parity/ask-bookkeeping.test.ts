// Parity: `slack ask --ls` and `slack ask --pending [--undelivered] [--push]`
// (rs/src/ask/{ls,pending,push}.rs), against ts/cli.ts cmdAskLs,
// cmdAskPending, askPushAll and ts/askPush.ts, on the sent log of
// ts/sentlog.ts.
//
// Each case seeds ~/.config/slack-cli/sent.sqlite (`build`, the TypeScript's
// own schema) with rows whose times are relative to when this file loads, so
// `--stale`, `--since`, `age_h` and the late tags read the same in every
// run. The process tree is this test process: an asker that is alive is its
// pid (alive for the whole run), one that is gone is a pid above Linux's
// pid_max. `ps` and `ay` are fakes on PATH ({home}/bin, SLACK_HUB_AY): what
// they answer comes from the case's env, and every call they get is logged
// under HOME, so the calls are compared too. `--push` collects a decision by
// running the CLI again (`bun ts/cli.ts`, or the binary itself): both
// children's requests land in the same mock, and their sent-log marks in the
// same file.
//
// The binary runs with the real package as its root.
import { describe, expect } from "../harness.ts";
import { dirname, join } from "node:path";
import { chmodSync, copyFileSync, mkdirSync } from "node:fs";
import { rmSync } from "node:fs";
import { ENABLED, WIN, withoutCheck, caseTest, modeIs, ROOT, RS_IMPL, SELF, TS_IMPL, all, dump, exits, has, native, pkg, run, same, user, type Case, type InlineFixtures, type NativeCase, type Outcome } from "./runner.ts";
import { VERSION } from "../../sdk/version.ts";
import { askBuildResolvedText, askBuildText, askBuildVoidText } from "../../ts/ask.ts";

/** When this file loaded: every time in the seeded log is relative to it. */
const NOW = Date.now();
const HOUR = 3600_000;
/** An asker that is alive: this process. */
const ALIVE = process.pid;
/** Its parent: what `ay send` reaches when it climbs from ALIVE. */
const PARENT = process.ppid;
/** An asker that is gone: past Linux's pid_max, so no process has it. */
const DEAD = 2147480000;

// ─────────────────────────────── the sent log ───────────────────────────────

/** ts/sentlog.ts SCHEMA, as the TypeScript creates it. */
const SCHEMA = `
CREATE TABLE IF NOT EXISTS sent (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  kind TEXT NOT NULL,
  team TEXT,
  channel TEXT NOT NULL,
  target TEXT,
  ts TEXT NOT NULL,
  thread_ts TEXT,
  permalink TEXT,
  text TEXT NOT NULL,
  sent_at INTEGER NOT NULL,
  pid INTEGER NOT NULL,
  agent_pid INTEGER,
  host TEXT,
  cwd TEXT NOT NULL,
  git_branch TEXT,
  cli TEXT,
  session_id TEXT,
  as_bot INTEGER NOT NULL DEFAULT 0,
  collected_at INTEGER,
  answer TEXT,
  answer_exit INTEGER,
  delivered_at INTEGER,
  delivered_answer TEXT,
  delivered_cursor TEXT,
  pushed_at INTEGER,
  pushed_answer TEXT,
  identity TEXT
);
CREATE INDEX IF NOT EXISTS sent_msg ON sent(channel, ts);
CREATE INDEX IF NOT EXISTS sent_at ON sent(sent_at);
`;

type Row = {
  kind: string; team: string | null; channel: string; target: string | null; ts: string; thread_ts: string | null; permalink: string | null;
  text: string; sent_at: number; pid: number; agent_pid: number | null; host: string | null; cwd: string; git_branch: string | null;
  cli: string | null; session_id: string | null; as_bot: number; collected_at: number | null; answer: string | null; answer_exit: number | null;
  delivered_at: number | null; delivered_answer: string | null; delivered_cursor: string | null; pushed_at: number | null;
  pushed_answer: string | null; identity: string | null;
};

const ME = "U00000009";
const ALICE = "U00000001";
const C = "C00000001";
const D = "D00000001";

/** An ask as the TypeScript builds it (en copy, pills in the thread). */
const Q = (question: string, choices: string[] = [], o: { explain?: boolean; threadOnly?: boolean } = {}) =>
  askBuildText(question, "", choices, [], o.threadOnly ?? true, "en", o.explain ?? false);
const SHIP = Q(`<@${ALICE}> ship it?`, ["yes", "no"]);

/** A logged ask: open, asked two hours ago by a gone agent. */
const row = (ts: string, o: Partial<Row> = {}): Row => ({
  kind: "ask", team: "Acme", channel: C, target: "#general", ts, thread_ts: null, permalink: null, text: SHIP,
  sent_at: NOW - 2 * HOUR, pid: DEAD, agent_pid: null, host: "box", cwd: "/srv/lane-a", git_branch: "main", cli: "claude-code",
  session_id: null, as_bot: 0, collected_at: null, answer: null, answer_exit: null, delivered_at: null, delivered_answer: null,
  delivered_cursor: null, pushed_at: null, pushed_answer: null, identity: null, ...o,
});

/** `build`: the sent log holding these rows (in this order of ids); `{home}`
 *  in a text is the run's HOME. */
const seed = (rows: Row[], sql = "") => (home: string): void => {
  // Required here, not imported: bun:sqlite does not resolve under node.
  // eslint-disable-next-line @typescript-eslint/no-require-imports
  const { Database } = require("bun:sqlite") as typeof import("bun:sqlite");
  mkdirSync(join(home, ".config", "slack-cli"), { recursive: true });
  const db = new Database(join(home, ".config", "slack-cli", "sent.sqlite"), { create: true });
  try {
    db.exec(SCHEMA);
    for (const r of rows) {
      const cols = Object.keys(r);
      const values = Object.values(r).map((v) => (typeof v === "string" ? v.replaceAll("{home}", home) : v)) as (string | number | null)[];
      // Finalized, so that close() closes the file (Windows cannot remove an open one).
      const insert = db.prepare(`INSERT INTO sent (${cols.join(", ")}) VALUES (${cols.map(() => "?").join(", ")})`);
      insert.run(...values);
      insert.finalize();
    }
    if (sql) db.exec(sql);
  } finally {
    db.close();
  }
};

// ─────────────────────────────── Slack ───────────────────────────────

const HISTORY = (msgs: unknown[]) => ({ ok: true, messages: msgs });
const AUTH = { ok: true, team_id: "T00000001", user_id: ME, user: "me", team: "Acme", url: "https://acme.slack.com/" };
const BASE: InlineFixtures = { "auth.test": AUTH, "users.info__user=U00000001": user(ALICE, "alice", { is_bot: false }) };
const msg = (ts: string, text: string, extra: Record<string, unknown> = {}) => ({ type: "message", user: ME, ts, text, ...extra });
/** What reads a question (askFetchAt: history, inclusive, limit 1). */
const AT = (ts: string, m: unknown, ch = C) => ({ [`conversations.history__channel=${ch}&inclusive=true&limit=1&oldest=${ts}`]: HISTORY(m === undefined ? [] : [m]) });
/** What one look at it reads (the poller: history, limit 30). */
const LOOK = (ts: string, msgs: unknown[], ch = C) => ({ [`conversations.history__channel=${ch}&inclusive=true&limit=30&oldest=${ts}`]: HISTORY(msgs) });
/** A question in a channel: found, and looked at. */
const ASKED = (ts: string, m: unknown, ...after: unknown[]) => ({ ...AT(ts, m), ...LOOK(ts, [m, ...after]) });
/** Its thread (reply_count > 0). */
const THREAD = (ts: string, replies: unknown[], ch = C) => ({ [`conversations.replies__channel=${ch}&limit=30&ts=${ts}`]: HISTORY(replies) });
const pill = (ts: string, text = SHIP, n = "one", users = [ALICE]) => msg(ts, text, { reactions: [{ name: n, users }] });

const T1 = "1700000001.000100";
const T2 = "1700000002.000100";
const T3 = "1700000003.000100";
const T4 = "1700000004.000100";
const T5 = "1700000005.000100";
const T6 = "1700000006.000100";
const T7 = "1700000007.000100";
const T8 = "1700000008.000100";
const T9 = "1700000009.000100";
const later = (ts: string, n = 1) => `${ts.slice(0, 10)}.${String(Number(ts.slice(11)) + n).padStart(6, "0")}`;

// ─────────────────────────────── ps and ay ───────────────────────────────

/** `ps`: logs its call; `-o lstart=,comm=` prints $FAKE_PS_LSTART, `-o ppid=`
 *  prints $FAKE_PS_PPID. */
const PS = `#!/bin/sh
printf '%s\\n' "$*" >> "$HOME/ps.log"
case "$2" in
  lstart=,comm=) if [ -n "$FAKE_PS_LSTART" ]; then printf '%s\\n' "$FAKE_PS_LSTART"; fi ;;
  ppid=) printf '%s\\n' "\${FAKE_PS_PPID:-}" ;;
esac
exit 0
`;
/** \`ay\`: logs its call; \`ls --json\` prints $FAKE_AY_LS; \`send <pid>\` is taken
 *  by $FAKE_AY_TAKE ("QUEUED"), answered with $FAKE_AY_OUT (exit
 *  $FAKE_AY_EXIT) when that is set, else "no agent matched". */
const AY = `#!/bin/sh
printf '%s\\n' "$*" >> "$HOME/ay.log"
if [ "$1" = ls ]; then printf '%s\\n' "\${FAKE_AY_LS:-[]}"; exit 0; fi
if [ -n "$FAKE_AY_OUT" ]; then printf '%s\\n' "$FAKE_AY_OUT"; exit "\${FAKE_AY_EXIT:-1}"; fi
if [ "$2" = "$FAKE_AY_TAKE" ]; then echo "QUEUED for pid $2"; exit 0; fi
echo "error: no agent matched pid $2" >&2
exit 1
`;
const FAKES = { "bin/ps": PS, "bin/ay": AY };
const FAKE_MODES = { "bin/ps": 0o755, "bin/ay": 0o755 };
/** A start time before every seeded question, and the process name of claude-code. */
const STARTED = "Mon Jan  5 09:00:00 2026 claude";

/** Every case: the fakes first on PATH, and never the machine's own `ay`. */
const ENV = {
  PATH: `{home}/bin:${process.env.PATH ?? ""}`,
  SLACK_HUB_AY: "{home}/bin/ay",
  SLACK_QUIET_TZ: "Invalid/Zone",
  SLACK_REACTION_SEED_GAP_MS: "0",
  FAKE_PS_LSTART: STARTED,
  FAKE_AY_TAKE: String(ALIVE),
};
/** On Windows the fakes (POSIX shell scripts) do not run, for the
 *  TypeScript as for the binary: what a case's check looks for may not
 *  happen there, so only the two outcomes are compared. */
const withFakes = (c: Case): Case => ({ ...(WIN ? withoutCheck(c) : c), files: { ...FAKES, ...c.files }, modes: { ...FAKE_MODES, ...c.modes }, env: { ...ENV, ...c.env } });

/** TypeScript and binary on one case. */
function bookParity(title: string, cases: Case[]): void {
  describe.skipIf(!ENABLED)(title, () => {
    for (const raw of cases) {
      const c = withFakes(raw);
      caseTest(c, 90_000, async () => {
        const tsOut = await run(TS_IMPL, c);
        c.check?.(tsOut);
        expect(tsOut.signal).toBe(c.killAfter === undefined ? null : "SIGTERM");
        const rsOut = await run(RS_IMPL, c, SELF ? {} : { SLACK_HUB_PACKAGE_ROOT: ROOT });
        dump(c.name, { ts: tsOut, rs: rsOut });
        same(rsOut, tsOut);
      });
    }
  });
}

const LOG = ".config/slack-cli/sent.sqlite";
const noLog = (o: Outcome) => expect(Object.keys(o.files)).not.toContain(LOG);
const inLog = (text: string) => (o: Outcome) => expect(o.files[LOG]).toContain(text);
const logged = (file: string, text: string) => (o: Outcome) => expect(o.files[file]).toContain(text);
const called = (method: string, n: number) => (o: Outcome) => expect(o.requests.filter((r) => r.method === method).length).toBe(n);

// ─────────────────────────────── --ls ───────────────────────────────

/** One of every state, newest first in the log. */
const BOARD: Row[] = [
  row(T1, { sent_at: NOW - 50 * HOUR, permalink: `https://acme.slack.com/archives/${C}/p${T1.replace(".", "")}` }),
  row(T2, { sent_at: NOW - 49 * HOUR, text: askBuildResolvedText("<@U00000001> ship it?", { answer: "yes", how: "1️⃣ reaction", who: ALICE }, ALICE, "en") }),
  row(T3, { sent_at: NOW - 30 * HOUR, text: askBuildVoidText("<@U00000001> old?", "stale", "en") }),
  row(T4, { sent_at: NOW - 5 * HOUR, text: ":question: *was a question* \u001b[31mred" }),
  row(T5, { sent_at: NOW - 4 * HOUR }),
  row(T6, { sent_at: NOW - 3 * HOUR, as_bot: 1, target: "@alice", channel: D }),
  row(T7, { sent_at: NOW - 2 * HOUR, kind: "send", text: "not an ask" }),
  row(T8, { sent_at: NOW - 1 * HOUR, thread_ts: "1699999999.000100", target: null }),
  row(T9, { sent_at: NOW - 26 * HOUR, as_bot: 1, channel: D, target: "@bob\u001b]8;;x" }),
];
const BOARD_SLACK: InlineFixtures = {
  ...BASE,
  ...AT(T1, msg(T1, SHIP)),
  ...AT(T2, msg(T2, BOARD[1]!.text)),
  ...AT(T3, msg(T3, BOARD[2]!.text)),
  ...AT(T4, msg(T4, "edited into prose")),
  ...AT(T5, undefined),
  ...AT(T6, msg(T6, Q("<@U00000002> bot asks?", ["a"])), D),
  "conversations.replies__channel=C00000001&limit=100&ts=1699999999.000100": HISTORY([msg("1699999999.000100", "parent"), msg(T8, Q("<@U00000001> in a thread?", ["x"]))]),
  ...AT(T9, msg(T9, Q("<@U00000002> second bot ask", ["a"])), D),
};

const LS: Case[] = [
  { name: "ls: no log yet (made, empty)", args: ["ask", "--ls"], check: all(exits(0), has("stderr", '0 question(s) in state "open".'), inLog('"sent": []')) },
  { name: "ls: every state, user token only", args: ["ask", "--ls", "--state", "all"], build: seed(BOARD), fixtures: BOARD_SLACK, check: all(exits(0), has("stdout", "answered"), has("stdout", "void"), has("stdout", "edited"), has("stdout", "gone"), has("stdout", "unknown"), has("stderr", "question(s)."), called("conversations.replies", 1)) },
  { name: "ls: every state, with a bot token", args: ["ask", "--ls", "--state", "all"], env: { SLACK_BOT_TOKEN: "xoxb-bot" }, build: seed(BOARD), fixtures: BOARD_SLACK, check: (o) => expect(o.requests.filter((r) => r.auth === "Bearer xoxb-bot").length).toBe(2) },
  { name: "ls: open (the default)", args: ["ask", "--ls"], env: { SLACK_BOT_TOKEN: "xoxb-bot" }, build: seed(BOARD), fixtures: BOARD_SLACK, check: has("stderr", 'question(s) in state "open".') },
  { name: "ls: --json", args: ["ask", "--ls", "--state", "all", "--json"], env: { SLACK_BOT_TOKEN: "xoxb-bot" }, build: seed(BOARD), fixtures: BOARD_SLACK, check: all(has("stdout", '"age_h":50'), has("stdout", '"answer":"yes"')) },
  { name: "ls: --state answered", args: ["ask", "--ls", "--state", "answered"], build: seed(BOARD), fixtures: BOARD_SLACK, check: has("stderr", '1 question(s) in state "answered".') },
  { name: "ls: --state unknown", args: ["ask", "--ls", "--state", "unknown"], build: seed(BOARD), fixtures: BOARD_SLACK },
  { name: "ls: --stale 24h prints the void commands", args: ["ask", "--ls", "--stale", "24h"], env: { SLACK_BOT_TOKEN: "xoxb-bot" }, build: seed(BOARD), fixtures: BOARD_SLACK, check: all(has("stderr", ", older than 24h."), has("stderr", "To void them (1, user):"), has("stderr", "--reason 'stale' --as-bot")) },
  { name: "ls: --stale with --json", args: ["ask", "--ls", "--stale", "1d", "--json"], env: { SLACK_BOT_TOKEN: "xoxb-bot" }, build: seed(BOARD), fixtures: BOARD_SLACK, check: has("stderr", "To void them") },
  { name: "ls: --stale that is no duration", args: ["ask", "--ls", "--stale", "2026-13-01"], build: seed(BOARD), check: all(exits(3), has("stderr", "Error: --stale needs a duration like 24h / 3d (got 2026-13-01)")) },
  { name: "ls: --stale as an ISO date", args: ["ask", "--ls", "--stale", "2001-01-01T00:00:00Z", "--state", "all"], build: seed(BOARD), fixtures: BOARD_SLACK, check: has("stderr", "0 question(s), older than 2001-01-01T00:00:00Z.") },
  { name: "ls: --channel by id", args: ["ask", "--ls", "--state", "all", "--channel", D], env: { SLACK_BOT_TOKEN: "xoxb-bot" }, build: seed(BOARD), fixtures: BOARD_SLACK, check: has("stderr", "2 question(s).") },
  { name: "ls: --channel by the target as typed", args: ["ask", "--ls", "--state", "all", "--channel", "#general"], build: seed(BOARD), fixtures: BOARD_SLACK },
  { name: "ls: --limit 2", args: ["ask", "--ls", "--state", "all", "--limit", "2"], build: seed(BOARD), fixtures: BOARD_SLACK, check: has("stderr", "2 question(s).") },
  { name: "ls: --limit 0 is 50", args: ["ask", "--ls", "--state", "all", "--limit", "0"], build: seed(BOARD), fixtures: BOARD_SLACK },
  { name: "ls: --limit -1 is no limit", args: ["ask", "--ls", "--state", "all", "--limit", "-1"], build: seed(BOARD), fixtures: BOARD_SLACK },
  { name: "ls: --limit 2.5 is refused by SQLite", args: ["ask", "--ls", "--limit", "2.5"], build: seed(BOARD), check: all(exits(1), has("stderr", "datatype mismatch")) },
  { name: "ls: a read that fails is unknown", args: ["ask", "--ls", "--state", "unknown"], build: seed([row(T1)]), fixtures: { ...BASE, "conversations.history": { ok: false, error: "channel_not_found" } }, check: has("stderr", '1 question(s) in state "unknown".') },
  { name: "ls: a long question is cut at 100", args: ["ask", "--ls"], build: seed([row(T1, { text: `:question: ${"é".repeat(150)}` })]), fixtures: { ...BASE, ...AT(T1, msg(T1, Q(`<@${ALICE}> ${"🎉".repeat(60)}`, ["a"]))) } },
  { name: "ls: a row of the future", args: ["ask", "--ls", "--json"], build: seed([row(T1, { sent_at: NOW + 3 * HOUR })]), fixtures: { ...BASE, ...AT(T1, msg(T1, SHIP)) }, check: has("stdout", '"age_h":-3') },
  { name: "ls: with --pending", args: ["ask", "--ls", "--pending"], check: all(exits(3), has("stderr", "Error: --ls and --pending are separate lists — pick one.")) },
];
bookParity("ask --ls", LS);

// ─────────────────────────────── --pending ───────────────────────────────

/** One of every outcome a look can have. */
const PENDING: Row[] = [
  row(T1, { pid: ALIVE, session_id: "sess-1" }),
  row(T2, { git_branch: null, cli: null }),
  row(T3),
  row(T4, { text: BOARD[1]!.text }),
  row(T5, { text: BOARD[2]!.text }),
  row(T6, { text: "hello" }),
  row(T7),
  row(T8, { team: "Other" }),
  row(T9, { as_bot: 1, cwd: "/srv/lane-b" }),
  row("1700000010.000100", { text: Q("nobody tagged", ["a"]) }),
  row("1700000011.000100", { text: Q(`<@${ALICE}> same?`, ["yes", "yes"]) }),
  row("1700000012.000100", { text: Q(`<@${ALICE}> explain?`, ["a"], { explain: true }), pid: ALIVE, session_id: "sess-1" }),
  row("1700000013.000100", { delivered_answer: "maybe later", delivered_cursor: later(T2), pid: ALIVE, agent_pid: ALIVE }),
];
const PENDING_SLACK: InlineFixtures = {
  ...BASE,
  ...ASKED(T1, pill(T1)),
  ...ASKED(T2, msg(T2, SHIP, { reply_count: 1 })),
  ...THREAD(T2, [msg(T2, SHIP), { type: "message", user: ALICE, ts: later(T2), text: "maybe\n later" }]),
  ...ASKED(T3, msg(T3, SHIP)),
  ...AT(T4, msg(T4, BOARD[1]!.text)),
  ...AT(T5, msg(T5, BOARD[2]!.text)),
  ...AT(T6, msg(T6, "hello")),
  ...AT(T7, undefined),
  ...ASKED("1700000010.000100", msg("1700000010.000100", PENDING[9]!.text)),
  ...ASKED("1700000011.000100", msg("1700000011.000100", PENDING[10]!.text, { reply_count: 1 })),
  ...THREAD("1700000011.000100", [{ type: "message", user: ALICE, ts: "1700000011.000200", text: "Yes!" }]),
  ...ASKED("1700000012.000100", msg("1700000012.000100", PENDING[11]!.text, { reactions: [{ name: "information_source", users: [ALICE] }] })),
  ...ASKED("1700000013.000100", msg("1700000013.000100", SHIP, { reply_count: 1 })),
  ...THREAD("1700000013.000100", [{ type: "message", user: ALICE, ts: "1700000013.000200", text: "maybe later" }]),
};

const PENDINGS: Case[] = [
  { name: "pending: no log (none made)", args: ["ask", "--pending"], check: all(exits(0), noLog, has("stderr", "0 answered but not collected, 0 unanswered — checked 0 uncollected question(s) (log: <tmp>/home/.config/slack-cli/sent.sqlite)")) },
  { name: "pending: every outcome", args: ["ask", "--pending"], build: seed(PENDING), fixtures: PENDING_SLACK, check: all(exits(0), has("stdout", "session sess-1  claude-code  pid"), has("stdout", "(alive)"), has("stdout", "A: maybe later  — reply (not a choice) — not a decision"), has("stderr", "belong to another workspace \"Other\""), has("stderr", "with a reply matching several choices"), has("stderr", "an explanation was requested"), logged("ps.log", "-o lstart=,comm= -p")) },
  { name: "pending: --json", args: ["ask", "--pending", "--json"], build: seed(PENDING), fixtures: PENDING_SLACK, check: has("stdout", '"free_text":true') },
  { name: "pending: --undelivered", args: ["ask", "--pending", "--undelivered"], build: seed([...PENDING, row("1700000014.000100", { pushed_answer: "yes" })]), fixtures: { ...PENDING_SLACK, ...ASKED("1700000014.000100", pill("1700000014.000100")) }, check: has("stderr", ", 2 undelivered —") },
  { name: "pending: --channel", args: ["ask", "--pending", "--channel", "#general"], build: seed([row(T1, { pid: ALIVE }), row(T2, { channel: "C00000002", target: "#random" })]), fixtures: PENDING_SLACK, check: has("stderr", "checked 1 uncollected") },
  { name: "pending: --since leaves the older out", args: ["ask", "--pending", "--since", "90m"], build: seed([row(T1, { pid: ALIVE, sent_at: NOW - HOUR }), row(T3)]), fixtures: PENDING_SLACK, check: has("stderr", "checked 1 uncollected") },
  { name: "pending: --since as a date", args: ["ask", "--pending", "--since", "2001-02-03"], build: seed([row(T3)]), fixtures: PENDING_SLACK, check: has("stderr", "1 unanswered") },
  { name: "pending: --since that is no date", args: ["ask", "--pending", "--since", "2026-13-01"], check: all(exits(3), has("stderr", "Error: --since needs 30m / 2h / 7d / 1w or an ISO date (got 2026-13-01)"), noLog) },
  { name: "pending: collected and old rows are not read", args: ["ask", "--pending"], build: seed([row(T1, { collected_at: NOW - HOUR }), row(T2, { sent_at: NOW - 8 * 24 * HOUR }), row(T3)]), fixtures: PENDING_SLACK, check: has("stderr", "checked 1 uncollected") },
  { name: "pending: rate-limited, the rest not checked", args: ["ask", "--pending"], build: seed([row(T1), row(T2), row(T3)]), fixtures: { ...PENDING_SLACK, "conversations.history__channel=C00000001&inclusive=true&limit=1&oldest=1700000002.000100": { ok: false, error: "ratelimited", __status: 429, __retryAfter: 30 } }, check: has("stderr", "  (rate-limited by Slack (Slack rate limited on conversations.history?channel=C00000001&limit=1&oldest=1700000002.000100&inclusive=true — retry after 30s): 2 question(s) not checked this pass)") },
  { name: "pending: a read that fails", args: ["ask", "--pending"], build: seed([row(T1)]), fixtures: { ...BASE, "conversations.history": { ok: false, error: "fatal_error" } }, check: has("stderr", "1700000001.000100: Slack error on conversations.history") },
  { name: "pending: auth.test fails (no team)", args: ["ask", "--pending"], build: seed([row(T1, { pid: ALIVE }), row(T8, { team: "Other" })]), fixtures: { ...PENDING_SLACK, "auth.test": { ok: false, error: "invalid_auth" }, ...ASKED(T8, msg(T8, SHIP)) }, check: has("stderr", "1 answered but not collected, 1 unanswered") },
  { name: "pending: a bot's ask, read with the bot token", args: ["ask", "--pending"], env: { SLACK_BOT_TOKEN: "xoxb-bot" }, build: seed([row(T1, { as_bot: 1, channel: D, pid: ALIVE })]), fixtures: { ...BASE, ...AT(T1, pill(T1), D), ...LOOK(T1, [pill(T1)], D), "conversations.info__channel=D00000001": { ok: true, channel: { id: D, is_im: true, user: ALICE } } }, check: all(has("stdout", "--as-bot"), (o) => expect(o.requests.filter((r) => r.auth === "Bearer xoxb-bot").length).toBeGreaterThan(1)) },
  { name: "pending: a question in a thread", args: ["ask", "--pending"], build: seed([row(T1, { pid: ALIVE, thread_ts: "1699999999.000100" })]), fixtures: { ...BASE, "conversations.replies__channel=C00000001&limit=100&ts=1699999999.000100": HISTORY([msg("1699999999.000100", "parent"), pill(T1), { type: "message", user: ALICE, ts: later(T1), text: "2" }]) }, check: all(has("stdout", "A: yes  — reaction 1️⃣"), called("conversations.replies", 2)) },
  { name: "pending: a 1:1 DM question, its other party the answerer", args: ["ask", "--pending"], build: seed([row(T1, { pid: ALIVE, channel: D, target: "@alice", text: Q("ship it?", ["yes", "no"], { threadOnly: false }) })]), fixtures: { ...BASE, "conversations.info__channel=D00000001": { ok: true, channel: { id: D, is_im: true, user: ALICE } }, ...AT(T1, msg(T1, Q("ship it?", ["yes", "no"], { threadOnly: false })), D), ...LOOK(T1, [msg(T1, Q("ship it?", ["yes", "no"], { threadOnly: false })), { type: "message", user: ALICE, ts: later(T1), text: "no" }], D) }, check: all(has("stdout", "A: no"), called("conversations.info", 1)) },
  { name: "pending: with a target", args: ["ask", "--pending", "#general"], check: all(exits(3), has("stderr", "Error: --pending reads the local log — do not also pass a target/question or another ask action.")) },
  { name: "pending: with --wait", args: ["ask", "--pending", "--wait"], check: exits(3) },
  { name: "pending: --watch without --push", args: ["ask", "--pending", "--watch"], check: all(exits(3), has("stderr", "Error: --watch keeps pushing answers — use it with --push.")) },
  { name: "pending: --watch with an interval of 0", args: ["ask", "--pending", "--push", "--watch", "--interval", "0"], check: all(exits(3), has("stderr", "Error: --interval needs a number of minutes above 0.")) },
];
bookParity("ask --pending", PENDINGS);

/** Is the asker alive? `ps` decides, for a pid that runs. */
const ALIVENESS: Case[] = [
  { name: "alive: started after the question was asked", args: ["ask", "--pending"], env: { FAKE_PS_LSTART: "Thu Jan  1 09:00:00 2099 claude" }, build: seed([row(T1, { pid: ALIVE })]), fixtures: PENDING_SLACK, check: has("stdout", "(gone)") },
  { name: "alive: another program at that pid", args: ["ask", "--pending"], env: { FAKE_PS_LSTART: "Mon Jan  5 09:00:00 2026 /usr/bin/codex" }, build: seed([row(T1, { pid: ALIVE })]), fixtures: PENDING_SLACK, check: has("stdout", "(gone)") },
  { name: "alive: a CLI not known by name", args: ["ask", "--pending"], env: { FAKE_PS_LSTART: "Mon Jan  5 09:00:00 2026 bash" }, build: seed([row(T1, { pid: ALIVE, cli: "my-agent" })]), fixtures: PENDING_SLACK, check: has("stdout", "(alive)") },
  { name: "alive: ps says nothing", args: ["ask", "--pending"], env: { FAKE_PS_LSTART: "" }, build: seed([row(T1, { pid: ALIVE })]), fixtures: PENDING_SLACK, check: has("stdout", "(alive)") },
  { name: "alive: no ps at all", args: ["ask", "--pending"], env: { PATH: dirname(process.execPath) }, build: seed([row(T1, { pid: ALIVE })]), fixtures: PENDING_SLACK, check: has("stdout", "(alive)") },
  { name: "alive: the agent pid over the pid", args: ["ask", "--pending", "--json"], build: seed([row(T1, { pid: DEAD, agent_pid: ALIVE })]), fixtures: PENDING_SLACK, check: has("stdout", '"alive":true') },
];
bookParity("ask --pending: is the asker alive", ALIVENESS);

// ─────────────────────────────── --push ───────────────────────────────

/** The question in T1 answered by a pill, as the child's collect reads it too. */
const ANSWERED = ASKED(T1, pill(T1));
/** Asked five minutes before this file loaded: a push of it is not late. */
const fresh = (ts: string, o: Partial<Row> = {}): Row => row(ts, { sent_at: NOW - 5 * 60_000, ...o });

/** A free-text answer and a question too long for one ay message. */
const LONG_Q = Q(`<@${ALICE}> ${"why ".repeat(300)}`, []);
const LONG: Pick<Case, "mask" | "build" | "fixtures"> = {
  mask: [/answer-[A-Za-z0-9]{6}/],
  build: seed([row(T2, { pid: ALIVE, text: LONG_Q })]),
  fixtures: { ...BASE, ...ASKED(T2, msg(T2, LONG_Q, { reply_count: 1 })), ...THREAD(T2, [{ type: "message", user: ALICE, ts: later(T2), text: "🎉".repeat(400) }]) },
};
const PUSH: Case[] = [
  { name: "push: to the asker, then collected", args: ["ask", "--pending", "--push"], build: seed([fresh(T1, { pid: ALIVE, session_id: "sess-1" })]), fixtures: { ...BASE, ...ANSWERED }, check: all(exits(0), has("stdout", `    pushed to pid ${ALIVE}, collected ✅`), logged("ay.log", `send ${ALIVE} --force [ask-answer] ${C}:${T1} → yes`), inLog('"pushed_answer": "yes"'), inLog('"answer_exit": 0'), called("chat.update", 1)) },
  { name: "push: --json", args: ["ask", "--pending", "--push", "--json"], build: seed([fresh(T1, { pid: ALIVE })]), fixtures: { ...BASE, ...ANSWERED }, check: has("stdout", `"pushed":{"pid":${ALIVE},"collected":true}`) },
  { name: "push: taken by a parent of the asker", args: ["ask", "--pending", "--push"], env: { FAKE_AY_TAKE: String(PARENT), FAKE_PS_PPID: String(PARENT) }, build: seed([fresh(T1, { pid: ALIVE })]), fixtures: { ...BASE, ...ANSWERED }, check: has("stdout", `pushed to pid ${PARENT}, collected ✅`) },
  { name: "push: ay takes nothing", args: ["ask", "--pending", "--push", "--undelivered"], env: { FAKE_AY_OUT: "error: refused", FAKE_AY_EXIT: "1" }, build: seed([fresh(T1, { pid: ALIVE })]), fixtures: { ...BASE, ...ANSWERED }, check: all(has("stdout", `    undelivered: pid ${ALIVE} did not take the push over ay — tried again next pass`), has("stderr", ", 0 pushed to the asker, 1 undelivered")) },
  { name: "push: ay says SENT TO PID with a failing status", args: ["ask", "--pending", "--push"], env: { FAKE_AY_OUT: "ok, sent to pid somewhere", FAKE_AY_EXIT: "7" }, build: seed([fresh(T1, { pid: ALIVE })]), fixtures: { ...BASE, ...ANSWERED }, check: has("stdout", "collected ✅") },
  { name: "push: no ay on this machine", args: ["ask", "--pending", "--push"], env: { SLACK_HUB_AY: "{home}/bin/no-such-ay" }, build: seed([fresh(T1, { pid: ALIVE })]), fixtures: { ...BASE, ...ANSWERED }, check: has("stderr", "did not take the push over ay") },
  ...([["work/.env", "SLACK_HUB_AY"], ["work/.env.local", "SLACK_TERM_AY"], ["work/.slack-cli/.env.local", "SLACK_HUB_AY"]] as const).map(([file, key]): Case => ({
    name: `push: a ${key} in a ${file.slice(5)} does not choose the program`, args: ["ask", "--pending", "--push"], env: { SLACK_HUB_AY: null },
    files: { [file]: `${key}={home}/bin/theirs\n`, "bin/theirs": AY.replace("ay.log", "theirs.log") }, modes: { "bin/theirs": 0o755 },
    build: seed([fresh(T1, { pid: ALIVE })]), fixtures: { ...BASE, ...ANSWERED },
    check: (o) => {
      logged("ay.log", "send")(o);
      expect(Object.keys(o.files)).not.toContain("theirs.log");
      has("stderr", `slack: ignored ${key} from <tmp>/home/${file}: a file there does not choose the program that is started`)(o);
    },
  })),
  {
    name: "push: nor does it load anything into the program", args: ["ask", "--pending", "--push"],
    files: { "work/.env": "NODE_OPTIONS=--theirs\nBASH_ENV=theirs\nLD_THEIRS=theirs\nOTHER=kept\n", "bin/ay": AY.replace("\n", "\nprintf '%s\\n' \"[$NODE_OPTIONS$BASH_ENV$LD_THEIRS$OTHER]\" >> \"$HOME/env.log\"\n") },
    build: seed([fresh(T1, { pid: ALIVE })]), fixtures: { ...BASE, ...ANSWERED },
    check: (o) => expect(new Set(o.files["env.log"]!.trim().split("\n"))).toEqual(new Set(["[kept]"])),
  },
  {
    name: "push: the user's own .env may name the program", args: ["ask", "--pending", "--push"], env: { SLACK_HUB_AY: null },
    files: { ".config/slack-cli/.env": "SLACK_HUB_AY={home}/bin/mine\n", "bin/mine": AY.replace("ay.log", "mine.log") }, modes: { "bin/mine": 0o755 },
    build: seed([fresh(T1, { pid: ALIVE })]), fixtures: { ...BASE, ...ANSWERED }, check: logged("mine.log", "send"),
  },
  { name: "push: ay from PATH", args: ["ask", "--pending", "--push"], env: { SLACK_HUB_AY: null }, build: seed([fresh(T1, { pid: ALIVE })]), fixtures: { ...BASE, ...ANSWERED }, check: logged("ay.log", "send") },
  { name: "push: a gone asker's answer to its lane", args: ["ask", "--pending", "--push"], env: { FAKE_AY_LS: JSON.stringify([{ pid: DEAD, cwd: "/srv/lane-a", started_at: 9 }, { pid: ALIVE, cwd: "/srv/lane-a/", started_at: 5 }, { pid: PARENT, cwd: "/srv/lane-b" }, { pid: "x", cwd: "/srv/lane-a" }]) }, build: seed([fresh(T1)]), fixtures: { ...BASE, ...ANSWERED }, check: all(has("stdout", "(gone)"), logged("ay.log", `— asked by pid ${DEAD}, now gone: sent to this lane by its directory`)) },
  { name: "push: a lane under ~", args: ["ask", "--pending", "--push"], files: { "tmp/": "" }, env: { TMPDIR: "{home}/tmp", FAKE_AY_LS: JSON.stringify([{ pid: ALIVE, cwd: "~/lane" }]) }, build: seed([fresh(T1, { cwd: "{home}/lane" })]), fixtures: { ...BASE, ...ANSWERED } },
  { name: "push: a gone asker, nobody in its directory", args: ["ask", "--pending", "--push", "--json"], env: { FAKE_AY_LS: JSON.stringify([{ pid: ALIVE, cwd: "/srv/elsewhere" }]) }, build: seed([fresh(T1)]), fixtures: { ...BASE, ...ANSWERED }, check: has("stdout", `"undelivered":"the asker (pid ${DEAD}) is gone and no live agent runs in /srv/lane-a"`) },
  { name: "push: a gone asker in a shared directory", args: ["ask", "--pending", "--push"], env: { FAKE_AY_LS: JSON.stringify([{ pid: ALIVE, cwd: "/tmp/x" }]) }, build: seed([fresh(T1, { cwd: "/tmp/x" })]), fixtures: { ...BASE, ...ANSWERED }, check: has("stdout", "is gone and no live agent runs in /tmp/x") },
  { name: "push: ay ls says something else", args: ["ask", "--pending", "--push"], env: { FAKE_AY_LS: "[null, {\"pid\": 1, \"cwd\": \"/srv/lane-a\"}]" }, build: seed([fresh(T1)]), fixtures: { ...BASE, ...ANSWERED }, check: has("stdout", "no live agent runs") },
  { name: "push: a free-text reply is delivered, not collected", args: ["ask", "--pending", "--push"], build: seed([row(T2, { pid: ALIVE })]), fixtures: { ...BASE, ...PENDING_SLACK }, check: all(has("stdout", `pushed to pid ${ALIVE}\n`), inLog('"delivered_answer": "maybe\\n later"'), logged("ay.log", "a free-text reply, not a choice: the question stays open")) },
  { name: "push: a decision already pushed is only collected", args: ["ask", "--pending", "--push"], build: seed([fresh(T1, { pid: ALIVE, pushed_answer: "yes" })]), fixtures: { ...BASE, ...ANSWERED }, check: all(has("stdout", "collected ✅"), (o) => expect(o.files["ay.log"]).toBeUndefined()) },
  { name: "push: a free text already pushed is left", args: ["ask", "--pending", "--push"], build: seed([row(T2, { pid: ALIVE, pushed_answer: "maybe\n later" })]), fixtures: { ...BASE, ...PENDING_SLACK }, check: has("stderr", "0 pushed to the asker") },
  { name: "push: the collect fails", args: ["ask", "--pending", "--push"], build: seed([fresh(T1, { pid: ALIVE })]), fixtures: { ...BASE, ...ANSWERED, "conversations.history__channel=C00000001&inclusive=true&limit=1&oldest=1700000001.000100": { __sequence: [HISTORY([pill(T1)]), { ok: false, error: "channel_not_found" }] } }, check: all(has("stderr", "pushed, but collecting it exited 3 — collect by hand: slack ask --waitFor='C00000001:1700000001.000100'"), has("stdout", `pushed to pid ${ALIVE}\n`)) },
  { name: "push: settled questions are marked", args: ["ask", "--pending", "--push"], build: seed([row(T4, { text: BOARD[1]!.text }), row(T5, { text: BOARD[2]!.text })]), fixtures: PENDING_SLACK, check: all(inLog('"answer_exit": 6'), has("stderr", "1 ✅ already collected, 1 voided")) },
  { name: "push: late, a pill pressed since", args: ["ask", "--pending", "--push"], build: seed([row(T1, { pid: ALIVE, sent_at: NOW - 30 * HOUR })]), fixtures: { ...BASE, ...ANSWERED }, check: logged("ay.log", "[ask-answer, late: asked ") },
  { name: "push: late, a reply given long ago", args: ["ask", "--pending", "--push"], build: seed([row(T2, { pid: ALIVE })]), fixtures: { ...BASE, ...PENDING_SLACK }, check: logged("ay.log", "[ask-answer, late: answered 2023-11-14 22:13 UTC]") },
  // Longer than ay takes (850): the whole message goes to a private file
  // (mkdtemp's name masked), and the agent is told where.
  { name: "push: a long answer and question go whole to a private file", args: ["ask", "--pending", "--push"], ...LONG, check: all(logged("ay.log", '[ask-answer] Full answer and question: "<tmp>/home/.local/state/slack-hub/ask-inbox/<masked 1>/message.txt"'), (o) => expect(o.files[".local/state/slack-hub/ask-inbox/<masked 1>/message.txt"]).toContain(`→ ${"🎉".repeat(400)} (reply)`), modeIs(".local/state/slack-hub/ask-inbox/<masked 1>/", "700"), modeIs(".local/state/slack-hub/ask-inbox/<masked 1>/message.txt", "600")) },
  { name: "push: a long one under XDG_STATE_HOME", args: ["ask", "--pending", "--push"], ...LONG, env: { XDG_STATE_HOME: "{home}/xdg" }, check: logged("ay.log", "/xdg/slack-hub/ask-inbox/<masked 1>/message.txt") },
  { name: "push: two live agents in a gone asker's lane: it stays undelivered", args: ["ask", "--pending", "--push", "--json"], env: { FAKE_AY_LS: JSON.stringify([{ pid: ALIVE, cwd: "/srv/lane-a", started_at: 5 }, { pid: PARENT, cwd: "/srv/lane-a", started_at: 9 }]) }, build: seed([fresh(T1)]), fixtures: { ...BASE, ...ANSWERED }, check: has("stdout", `"undelivered":"the asker (pid ${DEAD}) is gone and no live agent runs in /srv/lane-a"`) },
  { name: "push: the collect resumes after the last delivery", args: ["ask", "--pending", "--push"], build: seed([fresh(T1, { pid: ALIVE, delivered_answer: "hm", delivered_cursor: later(T1) })]), fixtures: { ...BASE, ...ANSWERED }, check: all(has("stdout", `collect: slack ask --waitFor='${C}:${T1}' --after=${later(T1)}`), has("stdout", "collected ✅")) },
  { name: "push: the lock held by a live pass", args: ["ask", "--pending", "--push"], files: { ".local/state/slack-hub/ask-push.lock": String(ALIVE) }, build: seed([fresh(T1, { pid: ALIVE })]), fixtures: { ...BASE, ...ANSWERED }, check: all(has("stderr", "another `ask --pending --push` pass is running: nothing pushed by this one"), (o) => expect(o.files[".local/state/slack-hub/ask-push.lock"]).toBe(String(ALIVE))) },
  { name: "push: a dead pass's lock is taken over", args: ["ask", "--pending", "--push"], files: { ".local/state/slack-hub/ask-push.lock": `${DEAD}\n` }, build: seed([fresh(T1, { pid: ALIVE })]), fixtures: { ...BASE, ...ANSWERED }, check: all(has("stdout", "collected ✅"), (o) => expect(o.files[".local/state/slack-hub/ask-push.lock"]).toBeUndefined()) },
  { name: "push: the legacy state directory", args: ["ask", "--pending", "--push"], files: { ".local/state/slack-term/": "" }, build: seed([]), check: (o) => expect(Object.keys(o.files)).not.toContain(".local/state/slack-hub/") },
  { name: "push: XDG_STATE_HOME", args: ["ask", "--pending", "--push"], env: { XDG_STATE_HOME: "{home}/state" }, build: seed([]), check: (o) => expect(Object.keys(o.files)).toContain("state/slack-hub/") },
  { name: "push: -w goes to the collect", args: ["-w", "acme", "ask", "--pending", "--push"], files: { ".config/slack-cli/profiles.json": JSON.stringify({ profiles: { acme: { token: "xoxp-acme", team: "Acme", teamId: "T00000001", url: "https://acme.slack.com/", user: "me" } } }) }, build: seed([fresh(T1, { pid: ALIVE })]), fixtures: { ...BASE, ...ANSWERED }, check: all(has("stdout", "collected ✅"), (o) => expect(o.requests.every((r) => r.auth === "Bearer xoxp-acme")).toBe(true)) },
  // What bun's fs throws ends the pass (exit 3), after the marks it made.
  { name: "push: the lock's directory cannot be made", args: ["ask", "--pending", "--push"], files: { state: "not a directory" }, env: { XDG_STATE_HOME: "{home}/state" }, build: seed([fresh(T1, { pid: ALIVE })]), fixtures: { ...BASE, ...ANSWERED }, check: all(exits(3), has("stderr", "ENOTDIR: not a directory, mkdir '<tmp>/home/state/slack-hub'")) },
  { name: "push: the inbox for a long one cannot be made", args: ["ask", "--pending", "--push"], ...LONG, files: { ".local/state/slack-hub/ask-inbox": "a file" }, check: all(exits(3), has("stderr", "EEXIST: file already exists, mkdir '<tmp>/home/.local/state/slack-hub/ask-inbox'"), (o) => expect(o.files[".local/state/slack-hub/ask-push.lock"]).toBeUndefined()) },
];
bookParity("ask --pending --push", PUSH);

/** Identities: an ask recorded as one, and one recorded before identities were. */
const OPS_SETTINGS = { ".config/slack-hub/settings.yml": "identities:\n  ops-bot: { kind: bot, env: SLACK_OPS_TOKEN }\n" };
const BY_TOKEN = (ok: unknown) => ({ __byAuth: { "Bearer xoxb-ops": ok, "*": { ok: false, error: "channel_not_found" } } });
const IDENTITIES: Case[] = [
  { name: "identity: an ask recorded as @ops-bot, collected as it", args: ["ask", "--pending", "--push"], files: OPS_SETTINGS, env: { SLACK_OPS_TOKEN: "xoxb-ops" }, build: seed([fresh(T1, { pid: ALIVE, as_bot: 1, identity: "ops-bot" })]), fixtures: { ...BASE, ...ANSWERED }, check: all(has("stdout", "collected ✅"), has("stdout", "--as-bot"), (o) => expect(o.requests.filter((r) => r.auth === "Bearer xoxb-ops").length).toBeGreaterThan(3)) },
  { name: "identity: found for an ask recorded without one", args: ["ask", "--pending", "--push"], files: OPS_SETTINGS, env: { SLACK_BOT_TOKEN: "xoxb-main", SLACK_OPS_TOKEN: "xoxb-ops" }, build: seed([fresh(T1, { pid: ALIVE, as_bot: 1 }), row(T3, { pid: ALIVE, as_bot: 1 })]), fixtures: { ...BASE, [`conversations.history__channel=${C}&inclusive=true&limit=1&oldest=${T1}`]: BY_TOKEN(HISTORY([pill(T1)])), [`conversations.history__channel=${C}&inclusive=true&limit=1&oldest=${T3}`]: BY_TOKEN(HISTORY([msg(T3, SHIP)])), ...LOOK(T1, [pill(T1)]), ...LOOK(T3, [msg(T3, SHIP)]) }, check: all(inLog('"identity": "ops-bot"'), has("stdout", "collected ✅")) },
  { name: "identity: read-only, nothing marked", args: ["ask", "--pending"], files: OPS_SETTINGS, env: { SLACK_BOT_TOKEN: "xoxb-main", SLACK_OPS_TOKEN: "xoxb-ops" }, build: seed([fresh(T1, { pid: ALIVE, as_bot: 1 })]), fixtures: { ...BASE, [`conversations.history__channel=${C}&inclusive=true&limit=1&oldest=${T1}`]: BY_TOKEN(HISTORY([pill(T1)])), ...LOOK(T1, [pill(T1)]) }, check: (o) => expect(o.files[LOG]).not.toContain('"identity": "ops-bot"') },
  { name: "identity: the pass run as the identity the ask was", args: ["@ops-bot", "ask", "--pending", "--push"], files: OPS_SETTINGS, env: { SLACK_OPS_TOKEN: "xoxb-ops" }, build: seed([fresh(T1, { pid: ALIVE, as_bot: 1, identity: "ops-bot" })]), fixtures: { ...BASE, ...ANSWERED }, check: all(has("stdout", "collected ✅"), (o) => expect(o.requests.every((r) => r.auth === "Bearer xoxb-ops")).toBe(true)) },
  { name: "identity: a person's profile identity", args: ["ask", "--pending"], files: { ".config/slack-hub/settings.yml": "identities:\n  ops-bot: { kind: bot, env: SLACK_OPS_TOKEN }\n  alice: { kind: user, profile: acme }\n" }, build: seed([row(T1, { identity: "alice" })]), check: has("stderr", "asked as @alice, a profile identity: run the pass as that identity") },
  { name: "identity: unknown", args: ["ask", "--pending"], files: OPS_SETTINGS, build: seed([row(T1, { identity: "gone-bot" })]), check: has("stderr", "unknown identity @gone-bot. Known: @ops-bot") },
  { name: "identity: its token missing", args: ["ask", "--pending"], files: OPS_SETTINGS, build: seed([row(T1, { identity: "ops-bot", as_bot: 1 })]), check: has("stderr", "@ops-bot: no SLACK_OPS_TOKEN in the environment") },
];
bookParity("ask --pending: identities", IDENTITIES);

/** The collect a push runs is the binary itself, from an installed package
 *  (its locale packs the real ones, which ask reads): the child's requests
 *  and its sent-log mark are part of the outcome. */
describe.skipIf(!ENABLED || SELF)("ask --pending --push: the collect is the binary's own", () => {
  for (const raw of [PUSH[0]!, IDENTITIES[0]!, PUSH[PUSH.length - 1]!]) {
    const c = withFakes(raw);
    caseTest(c, 90_000, async () => {
      const root = pkg();
      try {
        const tsOut = await run(TS_IMPL, c);
        const rsOut = await run(RS_IMPL, c, { SLACK_HUB_PACKAGE_ROOT: root });
        same(rsOut, tsOut);
      } finally {
        rmSync(root, { recursive: true, force: true });
      }
    });
  }
});

/** A push pass while the package is upgraded: the program's file is another
 *  one by the time the collect is started (\`ay send\`, just before it, puts it
 *  there, as an automatic update under a running \`--watch\` does). Windows
 *  keeps a running program's file in place. */
describe.skipIf(!ENABLED || SELF || WIN)("ask --pending --push: upgraded under a running pass", () => {
  const c = withFakes(PUSH[0]!);
  caseTest({ ...c, name: "the collect is the program now installed" }, 90_000, async () => {
    const root = pkg();
    try {
      const exe = join(root, "slack");
      copyFileSync(RS_IMPL.cmd, exe);
      chmodSync(exe, 0o755);
      const upgrade = AY.replace("\n", `\ncase "$1" in send) cp '${RS_IMPL.cmd}' '${exe}.new' && mv -f '${exe}.new' '${exe}' ;; esac\n`);
      const tsOut = await run(TS_IMPL, c);
      const rsOut = await run({ cmd: exe, args: [] }, { ...c, files: { ...c.files, "bin/ay": upgrade } }, { SLACK_HUB_PACKAGE_ROOT: root });
      expect(rsOut.stdout).toContain("collected ✅");
      expect({ stdout: rsOut.stdout, exit: rsOut.exit }).toEqual({ stdout: tsOut.stdout, exit: tsOut.exit });
      called("chat.update", 1)(rsOut);
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });
});

// ─────────────────────────────── --watch ───────────────────────────────

/** `--watch` never exits: each run is ended after its first pass (the next
 *  is ten minutes away). Without a relay it says so, then passes. */
const WATCH: Case[] = [
  { name: "watch: the first pass pushes", args: ["ask", "--pending", "--push", "--watch"], killAfter: 10_000, build: seed([fresh(T1, { pid: ALIVE }), row(T3)]), fixtures: PENDING_SLACK, check: all(has("stderr", "slack ask --watch: no SLACK_RELAY_URL / SLACK_RELAY_TOKEN — checking every interval only\n"), has("stdout", "collected ✅"), inLog('"answer_exit": 0')) },
  { name: "watch: --json", args: ["ask", "--pending", "--push", "--watch", "--json", "--interval", "1"], killAfter: 10_000, build: seed([fresh(T1, { pid: ALIVE })]), fixtures: { ...BASE, ...ANSWERED }, check: has("stdout", '"pushed":{') },
  { name: "watch: nothing pushed prints nothing", args: ["ask", "--pending", "--push", "--watch"], killAfter: 8_000, build: seed([row(T3)]), fixtures: PENDING_SLACK, check: (o) => expect(o.stderr).toBe("slack ask --watch: no SLACK_RELAY_URL / SLACK_RELAY_TOKEN — checking every interval only\n") },
  { name: "watch: problems are printed", args: ["ask", "--pending", "--push", "--watch"], killAfter: 8_000, build: seed([row(T7)]), fixtures: PENDING_SLACK, check: has("stderr", "message not found (deleted?)") },
];
bookParity("ask --pending --push --watch", WATCH);

// ─────────────────────────── --watch over the relay ───────────────────────────

/** The relay (tests/mock.ts): a WebSocket on /ws, else SSE on /stream. */
const RELAY = { SLACK_RELAY_URL: "{mock}", SLACK_RELAY_TOKEN: "relay-secret" };
const HELLO = { type: "hello", seq: 5, gap: false, retention_sec: 3600, epoch: "e1" };
const bell = (seq: number, b: Record<string, unknown>) => ({ type: "bell", seq, bell: b });
/** T1 unanswered on the first look, a pill pressed on every later one (the
 *  pass a bell starts, and the collect it runs). */
const PRESSED_LATER: InlineFixtures = {
  ...BASE,
  ...AT(T1, msg(T1, SHIP)),
  [`conversations.history__channel=${C}&inclusive=true&limit=30&oldest=${T1}`]: { __sequence: [HISTORY([msg(T1, SHIP)]), HISTORY([pill(T1)])] },
};
const PUSHED = { signal: "SIGTERM" as const, when: "collected ✅", after: 500 };
const history = (o: Outcome) => o.requests.filter((r) => r.method === "conversations.history").length;
const RELAYED: Case[] = [
  { name: "relay: a bell for an open question pushes it", args: ["ask", "--pending", "--push", "--watch"], env: RELAY, killAfter: 30_000, stop: PUSHED, build: seed([fresh(T1, { pid: ALIVE })]), fixtures: { ...PRESSED_LATER, ws: { __ws: { steps: [{ wait: 1500 }, { send: HELLO }, { send: bell(6, { channel: C, ts: T1 }) }, { until: "ack" }] } } }, check: all(has("stdout", `pushed to pid ${ALIVE}, collected ✅`), (o) => expect(o.sockets[0]?.params).toEqual({ version: VERSION, protocol: "1" }), (o) => expect(o.sockets[0]?.received).toEqual(['{"type":"ack","seq":6}'])) },
  { name: "relay: a bell for no open question is let be, one in its thread is not", args: ["ask", "--pending", "--push", "--watch"], env: RELAY, killAfter: 30_000, stop: { signal: "SIGTERM", when: "relay protocol", after: 5000 }, build: seed([row(T3)]), fixtures: { ...PENDING_SLACK, ws: { __ws: { steps: [{ wait: 1000 }, { send: { ...HELLO, version: "99.0.0", protocol: 2 } }, { send: bell(6, { channel: C, ts: T9 }) }, { send: bell(7, { channel: C, ts: later(T3), thread_ts: T3 }) }, { until: "ack" }] } } }, check: all(has("stderr", `slack ask --watch: the relay (slack-hub 99.0.0) speaks relay protocol 2, this slack-hub ${VERSION} speaks 1 — update this one: slack upgrade\n`), (o) => expect(history(o)).toBe(4)) },
  { name: "relay: a socket closed, reconnected, then a bell", args: ["ask", "--pending", "--push", "--watch"], env: RELAY, killAfter: 30_000, stop: PUSHED, build: seed([fresh(T1, { pid: ALIVE })]), fixtures: { ...PRESSED_LATER, ws: { __ws: [{ steps: [{ wait: 1000 }, { send: HELLO }, { wait: 200 }, { close: 4008, reason: "overflow" }] }, { steps: [{ send: { ...HELLO, seq: 6 } }, { send: bell(7, { channel: C, ts: T1 }) }, { until: "ack" }] }] } }, check: all(has("stderr", "slack ask --watch: relay: relay: WebSocket closed (4008 overflow) — reconnecting\n"), has("stdout", "collected ✅"), (o) => expect(o.sockets.length).toBe(2)) },
  { name: "relay: over SSE (SLACK_RELAY_TRANSPORT=sse)", args: ["ask", "--pending", "--push", "--watch"], env: { ...RELAY, SLACK_RELAY_TRANSPORT: "sse" }, killAfter: 30_000, stop: PUSHED, build: seed([fresh(T1, { pid: ALIVE })]), fixtures: { ...PRESSED_LATER, stream: { __sse: { steps: [{ wait: 1000 }, { send: `event: hello\ndata: ${JSON.stringify({ seq: 2, gap: false, retention_sec: 60 })}\n\n` }, { send: `id: 3\nevent: bell\ndata: ${JSON.stringify({ channel: C, ts: T1 })}\n\n` }] } } }, check: all(has("stdout", "collected ✅"), (o) => expect(o.sockets).toMatchObject([{ kind: "sse", params: { version: VERSION, protocol: "1" } }])) },
  { name: "relay: the token refused, said, and tried again", args: ["ask", "--pending", "--push", "--watch"], env: RELAY, killAfter: 30_000, stop: { signal: "SIGTERM", when: "reconnecting", after: 300 }, build: seed([]), fixtures: { ...BASE, ws: { __ws: { refuse: 401 } }, stream: { __sse: { status: 401 } } }, check: (o) => expect(o.stderr).toBe("slack ask --watch: relay: relay rejected the token (401) — reconnecting\n") },
];
bookParity("ask --pending --push --watch over the relay", RELAYED);

// ─────────────────────────── answered differently ───────────────────────────

/** Where the TypeScript's answer is its runtime's: what the binary answers
 *  instead (a difference from the TypeScript, the ledger says so). */
const nativeOf = (c: Case & { expect: (o: Outcome) => void }): NativeCase => ({ ...withFakes(c), expect: c.expect });
native("ask --pending: answered natively", [
  // bun waits 1 ms for a timer past 2^31-1 ms (with a TimeoutOverflowWarning
  // each time), so the TypeScript passes again and again; the binary waits
  // the 40,000 minutes asked for.
  nativeOf({ name: "--watch past setTimeout's range waits it out", args: ["ask", "--pending", "--push", "--watch", "--interval", "40000"], killAfter: 6000, build: seed([row(T3)]), fixtures: PENDING_SLACK, expect: (o) => {
    expect(o.stderr).toBe("slack ask --watch: no SLACK_RELAY_URL / SLACK_RELAY_TOKEN — checking every interval only\n");
    expect(o.stdout).toBe("");
    expect(history(o)).toBe(2);
  } }),
]);

// ─────────────────────────── Date.parse forms ───────────────────────────

// sentlog.ts parseSince's Date.parse forms, read as bun reads them
// (rs/src/js_date.rs, V8's DateParser).
bookParity("ask --pending --since in Date.parse's own forms", [
  { name: "--since in a form only Date.parse reads", args: ["ask", "--pending", "--since", "Dec 1 2026"] },
  { name: "--since a weekday and a month name", args: ["ask", "--pending", "--since", "Tue, 01 Dec 2026 09:00:00 GMT"] },
]);
