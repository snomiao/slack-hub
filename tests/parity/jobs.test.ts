// Parity: `--async` on any command (ts/cli.ts main()'s queue, with
// ts/asyncArgs.ts), `slack jobs [jobId]`, and the hidden `_post-worker
// <jobFile>` that runs a queued command, against rs/src/jobs.rs.
//
// A queued command runs in a detached worker after `slack` has exited: the
// TypeScript's is `bun ts/cli.ts _post-worker`, which runs `bun ts/cli.ts
// <command>`; the binary's is itself, twice. Each queue case waits (`settle`)
// until the job it queued is done or failed (and its callback has run), so
// the requests the worker's command made and the files it left are part of
// the outcome. The job id (time and random letters) is masked; its times are
// ISO times of the run. The binary runs with the real package as its root and
// RUSTIFY_HANDBACK_TRACE set, which its worker and the worker's command
// inherit: a hand-back anywhere shows in what a failed job records.
import { describe, expect } from "../harness.ts";
import { existsSync, readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import {
  caseTest, modeIs, seps, stdinOnWindows, WIN, ENABLED, ROOT, RS_IMPL, SELF, TS_IMPL, USERS, all, answers, dump, exits, handedBack, has, native, run, same,
  type Case, type InlineFixtures, type Outcome, type Route,
} from "./runner.ts";

const NATIVE_ENV = SELF ? {} : { SLACK_HUB_PACKAGE_ROOT: ROOT, RUSTIFY_HANDBACK_TRACE: "1" };

function jobsParity(title: string, cases: Case[]): void {
  describe.skipIf(!ENABLED)(title, () => {
    for (const c of cases) {
      caseTest(c, 90_000, async () => {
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

const STATE = ".local/state/slack-post";
const JOBS = `${STATE}/jobs`;
/** `${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 6)}`. */
const JOB_ID = /\b[0-9a-z]{8}-[0-9a-z]{1,4}\b/;
const QUIET = { SLACK_QUIET_TZ: "Invalid/Zone", SLACK_HUB_ATTRIBUTION: "off" };

const BASE: InlineFixtures = {
  "auth.test": { ok: true, team_id: "T00000001", user_id: "U00000009", user: "me", team: "Acme", url: "https://acme.slack.com/" },
  "conversations.list": { ok: true, channels: [{ id: "C00000001", name: "general" }] },
  "conversations.history": { ok: true, messages: [{ type: "message", user: "U00000001", ts: "1700000500.000100", text: "ship it?" }] },
  "chat.getPermalink": { ok: true, permalink: "https://acme.slack.com/archives/C00000001/p1700000000000100" },
  "search.messages": { ok: true, messages: { total: 0, matches: [], paging: { count: 20, total: 0, page: 1, pages: 1 } } },
  ...USERS,
};

/** A job file as `--async` writes it. */
const job = (j: Record<string, unknown>): string => JSON.stringify(j, null, 2);
/** Jobs a case starts with: their names are known (and not JOB_ID's
 *  shape, which is masked), the queued one's is not. */
const SEEDED = ["in-flight-1", "in-flight-2", "done-1", "m0000001-aaaa"];

/** The job the case queued (not one it started with) is done or failed. */
const queuedJobEnded = (home: string): boolean => {
  const dir = join(home, JOBS);
  if (!existsSync(dir)) return false;
  return readdirSync(dir).some((f) => {
    if (!f.endsWith(".json") || SEEDED.includes(f.slice(0, -5))) return false;
    try {
      return /^(done|failed)$/.test(JSON.parse(readFileSync(join(dir, f), "utf8")).status);
    } catch {
      return false;
    }
  });
};
/** …and its callback wrote `file`. */
const andWrote = (file: string) => (home: string): boolean => queuedJobEnded(home) && existsSync(join(home, file));

const queued = (c: Case): Case => ({ fixtures: BASE, mask: [JOB_ID], settle: queuedJobEnded, ...c, env: { ...QUIET, ...c.env } });
/** The file of the job a case queued, by its masked name. */
const jobFile = (o: Outcome): string => o.files[`${JOBS}/<masked 1>.json`] ?? "";
const jobHas = (text: string) => (o: Outcome) => expect(jobFile(o)).toContain(text);

// ─────────────────────────────── --async ───────────────────────────────

const IN_FLIGHT = {
  [`${STATE}/last-failed.json`]: JSON.stringify({ jobId: "failed-before", target: "send #general earlier", error: "Slack error on chat.postMessage: not_in_channel", finishedAt: "2026-12-01T00:00:00.000Z" }, null, 2),
  [`${JOBS}/in-flight-1.json`]: job({ jobId: "in-flight-1", status: "running", target: "send #general one", createdAt: "2026-12-01T00:00:01.000Z" }),
  [`${JOBS}/in-flight-2.json`]: job({ jobId: "in-flight-2", status: "queued", target: "send #general two", createdAt: "2026-12-01T00:00:02.000Z" }),
  [`${JOBS}/done-1.json`]: job({ jobId: "done-1", status: "done", target: "send #general three", createdAt: "2026-12-01T00:00:03.000Z" }),
  [`${JOBS}/notes.txt`]: "not a job",
};
const IDS = { ".config/slack-hub/settings.yml": "identities:\n  ops: {kind: bot, env: OPS}\n" };

const QUEUE: Case[] = [
  queued({ name: "async: a send is queued; the worker runs it, the gate refuses, the failure is kept", args: ["send", "#general", "hi", "--async"], check: all(exits(0), has("stdout", "✓ Queued (job: <masked 1>) · check: slack jobs <masked 1>\n"), jobHas('"status": "failed"'), jobHas("Rerun with --code="), (o) => expect(o.files[`${STATE}/last-failed.json`]).toContain('"jobId": "<masked 1>"'), modeIs(`${JOBS}/`, "700"), modeIs(`${STATE}/last-failed.json`, "600"), (o) => expect(o.requests.some((r) => r.method === "auth.test")).toBe(true)) }),
  queued({ name: "async --json, after a failed post, with posts in flight", args: ["send", "#general", "hi", "--async", "--json"], files: IN_FLIGHT, check: all(has("stdout", '"queued":true,"jobId":"<masked 1>","statusFile":"<tmp>/home/.local/state/slack-post/jobs/<masked 1>.json","lastFailed":{"jobId":"failed-before"'), has("stdout", '"inFlight":[')) }),
  queued({ name: "async: what failed last and what is in flight, on stderr", args: ["send", "#general", "hi", "--async"], files: IN_FLIGHT, check: all(has("stderr", "⚠ Last post failed (job: failed-before, target: send #general earlier): Slack error on chat.postMessage: not_in_channel\n"), has("stderr", "⏳ In-flight posts (2): ")) }),
  queued({ name: "async: a last-failed.json that is not JSON", args: ["send", "#general", "hi", "--async"], files: { [`${STATE}/last-failed.json`]: "{nope" }, check: exits(0) }),
  queued({ name: "async: a last-failed.json that is not an object", args: ["send", "#general", "hi", "--async"], files: { [`${STATE}/last-failed.json`]: "7" }, check: has("stderr", "⚠ Last post failed (job: undefined, target: undefined): undefined") }),
  // On Windows the JavaScript's `send … -` ends at Bun.stdin.text() (exit 0,
  // nothing said: STDIN_TEXT_ON_WINDOWS), where the binary's reads stdin.
  queued(stdinOnWindows({ name: "async: stdin goes in the job, and to the command", args: ["send", "#general", "-", "--async"], stdin: "piped text\n", check: all(jobHas("Rerun with --code="), (o) => expect(jobFile(o)).not.toContain('"stdin"')) })),
  queued({ name: "async: as @ops, the worker runs it as @ops", args: ["@ops", "send", "#general", "hi", "--async"], env: { OPS: "xoxb-ops" }, files: IDS, check: all(jobHas('"who": "ops"'), (o) => expect(o.requests.find((r) => r.method === "auth.test")?.auth).toBe("Bearer xoxb-ops")) }),
  queued({ name: "async: the callback is told how it went", args: ["send", "#general", "hi", "--async", "--async-callback", 'printf "%s %s ts=%s" "$SLACK_POST_JOB_ID" "$SLACK_POST_STATUS" "$SLACK_POST_TS" > "$HOME/callback.txt"'], settle: andWrote("callback.txt"), check: (o) => expect(o.files["callback.txt"]).toBe("<masked 1> failed ts=") }),
  queued({ name: "async: --async-callback=…", args: ["search", "deploy", "--async-callback=echo $SLACK_POST_STATUS > \"$HOME/cb\"", "--async"], settle: andWrote("cb"), check: (o) => expect(o.files.cb).toBe("done\n") }),
  queued({ name: "async: any command, done", args: ["search", "deploy", "--async"], check: all(jobHas('"status": "done"'), (o) => expect(o.files[`${STATE}/last-failed.json`]).toBeUndefined()) }),
  queued({ name: "async: a done job clears last-failed.json", args: ["search", "deploy", "--async"], files: { [`${STATE}/last-failed.json`]: "{}" }, check: (o) => expect(o.files[`${STATE}/last-failed.json`]).toBeUndefined() }),
  queued({ name: "async: a command yargs refuses is queued all the same", args: ["nosuch", "--async"], check: jobHas('"status": "failed"') }),
  queued({ name: "async: -w goes along", args: ["send", "#general", "hi", "--workspace", "missing", "--async"], check: jobHas('Workspace \\"missing\\" not found') }),
];

/** A run of the queue that queues nothing. */
const NOT_QUEUED: Case[] = [
  { name: "async: --async-callback with nothing after it", args: ["send", "#general", "hi", "--async", "--async-callback"], fixtures: BASE, check: all(exits(1), has("stderr", "--async-callback needs a command\n")) },
  { name: "async: --async-callback before --", args: ["search", "x", "--async-callback", "--", "y"], fixtures: BASE, check: all(exits(1), has("stderr", "--async-callback needs a command\n")) },
  { name: "async: --help wins", args: ["send", "--async", "--help"], fixtures: BASE, check: all(exits(0), has("stdout", "slack send <target> <message>")) },
  { name: "async: -h wins", args: ["search", "-h", "--async"], fixtures: BASE, check: exits(0) },
  { name: "async: after --, it is yargs' (and not queued)", args: ["send", "#general", "--", "--async"], env: QUIET, fixtures: BASE, check: all(exits(1), has("stderr", "Not enough non-option arguments: got 1, need at least 2")) },
  { name: "async: --async-callback alone is an unknown option", args: ["search", "deploy", "--async-callback", "x"], fixtures: BASE, check: all(exits(1), has("stderr", "Unknown argument")) },
  { name: "async: an unknown identity comes first", args: ["@nobody", "send", "#general", "hi", "--async"], fixtures: BASE, check: exits(2) },
];

// ─────────────────────────────── jobs ───────────────────────────────

const LISTED = {
  [`${JOBS}/m0000001-aaaa.json`]: job({ jobId: "m0000001-aaaa", status: "done", target: "send #general hi", createdAt: "2026-12-01T09:00:00.000Z", startedAt: "2026-12-01T09:00:01.000Z", finishedAt: "2026-12-01T09:00:02.000Z", ts: "1700000000.000100", permalink: "https://acme.slack.com/archives/C00000001/p1700000000000100", forwardArgs: ["send", "#general", "hi"] }),
  [`${JOBS}/m0000002-bbbb.json`]: job({ jobId: "m0000002-bbbb", status: "failed", target: "send #nope \u001b[31mx", createdAt: "2026-12-02T09:00:00.000Z", finishedAt: "2026-12-02T09:00:02.000Z", error: "Rerun with --code=abcd\nchannel not found: #nope \u001b[31mred", who: "ops", stdin: "secret text" }),
  [`${JOBS}/m0000003-cccc.json`]: job({ jobId: "m0000003-cccc", status: "running", target: "search deploy", createdAt: "2026-12-03T09:00:00.000Z" }),
  [`${JOBS}/m0000004-dddd.json`]: job({ jobId: "m0000004-dddd", status: "queued", target: "news", createdAt: "2026-11-30T09:00:00.000Z" }),
  [`${JOBS}/half.json`]: '{"jobId": "half',
  [`${JOBS}/README`]: "not a job",
};

const JOBS_CASES: Case[] = [
  { name: "jobs: none yet", args: ["jobs"], check: all(exits(0), has("stdout", "No --async jobs yet.\n")) },
  { name: "jobs: none yet, --json", args: ["jobs", "--json"], check: all(exits(0), (o) => expect(o.stdout).toBe("")) },
  { name: "jobs: newest first, a half-written one skipped", args: ["jobs"], files: LISTED, check: all(has("stdout", "2026-12-03 09:00:00  m0000003-cccc  running  \n"), has("stdout", "  m0000002-bbbb  failed   channel not found: #nope red\n")) },
  { name: "jobs --limit 2", args: ["jobs", "--limit", "2"], files: LISTED },
  { name: "jobs --limit 0 is one", args: ["jobs", "--limit", "0"], files: LISTED },
  { name: "jobs --limit 1.5", args: ["jobs", "--limit", "1.5"], files: LISTED },
  // yargs makes it NaN: `.slice(0, Math.max(1, NaN))` lists none.
  { name: "jobs --limit that is not a number", args: ["jobs", "--limit", "x"], files: LISTED },
  { name: "jobs --json", args: ["jobs", "--json"], files: LISTED, check: has("stdout", '{"jobId":"m0000003-cccc","status":"running","createdAt":"2026-12-03T09:00:00.000Z"}\n') },
  { name: "jobs <id>: who, the command, the times, the output", args: ["jobs", "m0000002-bbbb"], files: LISTED, check: all(has("stdout", "job m0000002-bbbb: failed as @ops\n  command: slack send #nope x\n"), has("stdout", "  output:\n    Rerun with --code=abcdchannel not found: #nope red\n")) },
  { name: "jobs <id>: a done one", args: ["jobs", "m0000001-aaaa"], files: LISTED, check: has("stdout", "  permalink: https://acme.slack.com/archives/C00000001/p1700000000000100\n") },
  { name: "jobs <id> --json: never the stdin", args: ["jobs", "m0000002-bbbb", "--json"], files: LISTED, check: (o) => expect(o.stdout).not.toContain("secret") },
  { name: "jobs <id>: not there", args: ["jobs", "nope"], files: LISTED, check: all(exits(1), has("stderr", "Error: job not found: nope (list them: slack jobs)\n")) },
  { name: "jobs <id>: not a job id", args: ["jobs", "../jobs/m0000001-aaaa"], files: LISTED, check: exits(1) },
  { name: "jobs <id>: capitals are not a job id", args: ["jobs", "M0000001-AAAA"], files: LISTED, check: exits(1) },
  { name: "jobs: no token needed", args: ["jobs"], env: { SLACK_TOKEN: null }, files: LISTED, check: exits(0) },
  { name: "jobs: a job without a time sorts last", args: ["jobs"], files: { ...LISTED, [`${JOBS}/m0000005-eeee.json`]: job({ jobId: "m0000005-eeee", status: "queued" }) }, check: has("stdout", "  m0000005-eeee  queued   \n") },
  { name: "jobs: a job that is not an object", args: ["jobs", "--json"], files: { [`${JOBS}/m0000005-eeee.json`]: "[1]" }, check: has("stdout", "{}\n") },
];

// ─────────────────────────────── _post-worker ───────────────────────────────

const WORKER: Case[] = [
  { name: "_post-worker: a job run as the queue would", args: ["_post-worker", `{home}/${JOBS}/m0000001-aaaa.json`], fixtures: BASE, files: { [`${JOBS}/m0000001-aaaa.json`]: job({ jobId: "m0000001-aaaa", status: "queued", target: "search deploy", createdAt: "2026-12-01T09:00:00.000Z", callback: null, forwardArgs: ["search", "deploy", "--json"] }) }, check: all(exits(0), (o) => expect(o.files[`${JOBS}/m0000001-aaaa.json`]).toContain('"status": "done"')) },
  { name: "_post-worker: a command that fails", args: ["_post-worker", `{home}/${JOBS}/m0000001-aaaa.json`], env: QUIET, fixtures: BASE, files: { [`${JOBS}/m0000001-aaaa.json`]: job({ jobId: "m0000001-aaaa", status: "queued", target: "send #nope hi", forwardArgs: ["send", "#nope", "hi"], stdin: "x" }) }, check: (o) => expect(o.files[`${STATE}/last-failed.json`]).toContain("channel not found: #nope") },
  { name: "_post-worker: a command whose output is no JSON", args: ["_post-worker", `{home}/${JOBS}/m0000001-aaaa.json`], fixtures: BASE, files: { [`${JOBS}/m0000001-aaaa.json`]: job({ jobId: "m0000001-aaaa", status: "queued", forwardArgs: ["auth", "ls"] }) }, check: (o) => expect(o.files[`${JOBS}/m0000001-aaaa.json`]).toContain('"status": "done"') },
];

// What the worker and `jobs` used to hand back: a missing job file is the
// error bun's fs throws; a job file of a shape slack-hub never writes, which
// the TypeScript meets with a SyntaxError or TypeError in its runtime's
// words, is one plain line of the binary's own.
const FORMERLY_HANDED_BACK: Case[] = [
  { name: "_post-worker: no such job file", args: ["_post-worker", "nope.json"], check: all(exits(1), has("stderr", "ENOENT: no such file or directory, open 'nope.json'")) },
  { name: "jobs <id>: who and callback that are not strings", args: ["jobs", "m0000001-aaaa"], files: { [`${JOBS}/m0000001-aaaa.json`]: job({ jobId: "m0000001-aaaa", status: "done", who: 7, target: "x" }) } },
];

native("native: job files slack-hub did not write", [
  { name: "_post-worker: a job file that is not JSON", args: ["_post-worker", "bad.json"], files: { "work/bad.json": "{" }, expect: answers({ stderr: "bad.json: not a job file slack-hub wrote\n", exit: 1 }) },
  { name: "jobs <id>: a job file that is not JSON", args: ["jobs", "m0000001-aaaa"], files: { [`${JOBS}/m0000001-aaaa.json`]: "{" }, expect: (o) => answers({ stderr: `<tmp>/home/${JOBS}/m0000001-aaaa.json: not a job file slack-hub wrote\n`, exit: 1 })({ ...o, stderr: seps(o.stderr) }) },
  { name: "jobs: a status that is not a string", args: ["jobs"], files: { [`${JOBS}/m0000001-aaaa.json`]: job({ jobId: "m0000001-aaaa", status: 5 }) }, expect: (o) => answers({ stderr: `<tmp>/home/${JOBS}/m0000001-aaaa.json: not a job file slack-hub wrote\n`, exit: 1 })({ ...o, stderr: seps(o.stderr) }) },
]);

const HANDED_BACK: Route[] = [
];

jobsParity("parity: --async queues the command", QUEUE);
jobsParity("parity: --async that queues nothing", NOT_QUEUED);
jobsParity("parity: jobs", JOBS_CASES);
jobsParity("parity: _post-worker", WORKER);
jobsParity("parity: jobs and the worker, formerly handed back", FORMERLY_HANDED_BACK);
handedBack("parity: jobs and the worker hand back", HANDED_BACK);
