// Parity: the commands on the desktop session's internal API and the newer
// public ones (rs/src/{todos,drafts,lists,session}.rs): `todos` (ls, add,
// done, edit, rm), `drafts` (ls, new, get, edit, delete) and `lists` (<ref>,
// create, add, set, share), against ts/cli.ts cmdTodos, cmdTodosWrite,
// cmdDrafts, cmdDraftGet, the drafts handlers, cmdLists and
// cmdListsCreate/Add/Set/Share.
//
// Every case runs the binary with RUSTIFY_HANDBACK_TRACE set, so a hand-back
// would print the trace line: an outcome equal to the TypeScript's is the
// binary's own. Gates drop the quiet-hours clock (SLACK_QUIET_TZ=Invalid/Zone)
// except the cases about it, whose minute the runner normalises. A case that
// passes the code reads it from the TypeScript's preview first.
import { describe, expect } from "../harness.ts";
import {
  caseTest, ENABLED, PROFILES_FILE, ROOT, RS_IMPL, SELF, TS_IMPL, USERS, all, dump, exits, handedBack, has, native, run, same, user,
  type Case, type InlineFixtures, type Outcome, type Route,
} from "./runner.ts";

const QUIET = { SLACK_QUIET_TZ: "Invalid/Zone" };
const SESSION = { SLACK_TOKEN: "xoxc-session", SLACK_COOKIE: "xoxd-c" };

/** TypeScript and binary on one case; the binary must not hand back. */
function sessionParity(title: string, cases: Case[]): void {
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
const wrote = (method: string) => (o: Outcome) => expect(o.requests.some((r) => r.method === method)).toBe(true);
const notWritten = (...methods: string[]) => (o: Outcome) => expect(o.requests.some((r) => methods.includes(r.method))).toBe(false);
const body = (method: string, needle: string) => (o: Outcome) => expect(o.requests.find((r) => r.method === method)?.body ?? "").toContain(needle);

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

// ─────────────────────────────── fixtures ───────────────────────────────

const ME = "U00000009";
const AUTH = { ok: true, team_id: "T00000001", user_id: ME, user: "me", team: "Acme", url: "https://acme.slack.com/" };
const PEOPLE: InlineFixtures = { ...USERS, [`users.info__user=${ME}`]: user(ME, "me", { profile: { display_name: "Me \u001b[31mred\u001b[0m" } }) };
const C1 = "C00000001";
const D1 = "D00000001"; // with alice
const D2 = "D00000002"; // with yourself
const TS1 = "1700000000.000100";
const TS2 = "1700000100.000200";
const TS3 = "1700000200.000300";
const PAST = 1600000000;
const FUTURE = 2000000000;
const CHANNEL = { ok: true, channel: { id: C1, name: "general" } };
const IM = (u: string) => ({ ok: true, channel: { id: "D0", is_im: true, user: u } });
const replies = (ch: string, ts: string, msgs: unknown[]): InlineFixtures => ({ [`conversations.replies__channel=${ch}&limit=1&ts=${ts}`]: { ok: true, messages: msgs } });

const saved = (items: unknown[], next?: string) => ({ ok: true, saved_items: items, ...(next === undefined ? {} : { response_metadata: { next_cursor: next } }) });
const item = (ch: string, ts: string, extra: Record<string, unknown> = {}) => ({ item_id: ch, ts, item_type: "message", todo_state: "to_do", state: "in_progress", date_due: 0, date_completed: 0, is_archived: false, ...extra });

const ITEMS = [
  item(C1, TS3, { state: "completed", todo_state: "completed", date_completed: 1700000300 }),
  item(D1, TS2, { date_due: FUTURE }),
  { item_id: "", ts: "", item_type: "file", todo_state: "saved" },
  item(C1, TS1, { date_due: String(PAST) }),
  item(D2, "1700000050.000000", { todo_state: "saved", date_due: "soon" }),
  "not-an-item",
];
const LONG = `${"long words ".repeat(12)}end\nsecond line`;
const TODOS: InlineFixtures = {
  ...PEOPLE,
  "auth.test": AUTH,
  "saved.list": saved(ITEMS),
  "conversations.info": { __sequence: [CHANNEL, IM("U00000001"), IM(ME)] },
  ...replies(C1, TS1, [{ user: "U00000002", ts: TS1, text: "first line\nsecond" }]),
  ...replies(D1, TS2, [{ user: "U00000003", ts: TS2, text: `\u001b[1m${LONG}` }]),
  ...replies(D2, "1700000050.000000", [{ user: "U00000001", ts: "1700000049.000000", text: "a different message" }]),
};

// ─────────────────────────────── todos ls ───────────────────────────────

const TODOS_LS: Case[] = [
  { name: "todos: none", args: ["todos"], env: SESSION, fixtures: { "saved.list": saved([]) }, check: all(exits(0), has("stdout", "No to-dos.\n")) },
  { name: "todos ls --json: none goes to stderr", args: ["todos", "ls", "--json"], env: SESSION, fixtures: { "saved.list": saved([]) }, check: has("stderr", "No to-dos.\n") },
  { name: "todos list --filter saved: none", args: ["todos", "list", "--filter", "saved"], env: SESSION, fixtures: { "saved.list": saved([]) }, check: all(has("stdout", "No saved items.\n"), body("saved.list", "filter=saved")) },
  { name: "todos: every kind of item", args: ["todos"], env: SESSION, fixtures: TODOS, check: all(exits(0), has("stdout", "OVERDUE"), has("stdout", "@self"), has("stdout", "(file)"), has("stdout", "(message not readable)")) },
  { name: "todos --json: every kind of item", args: ["todos", "--json"], env: SESSION, fixtures: TODOS, check: has("stdout", '"permalink":"https://acme.slack.com/archives/') },
  { name: "todos -n 2", args: ["todos", "-n", "2"], env: SESSION, fixtures: TODOS },
  { name: "todos --limit=1e21 shows all", args: ["todos", "--limit=1e21"], env: SESSION, fixtures: TODOS },
  { name: "todos --limit 0", args: ["todos", "--limit", "0"], env: SESSION, fixtures: TODOS, check: all(exits(2), has("stderr", "(got 0)"), noRequests) },
  { name: "todos --limit 1.5", args: ["todos", "--limit", "1.5"], fixtures: TODOS, check: all(exits(2), has("stderr", "(got 1.5)")) },
  { name: "todos -n 1 -n 2", args: ["todos", "-n", "1", "-n", "2"], fixtures: TODOS, check: all(exits(2), has("stderr", "(got 1,2)")) },
  { name: "todos -n -3", args: ["todos", "-n", "-3"], fixtures: TODOS, check: exits(2) },
  { name: "todos: an xoxp token sends the cookie only to the session", args: ["todos"], env: { SLACK_COOKIE: "xoxd-c" }, fixtures: TODOS },
  { name: "todos: auth.test fails, links are channel:ts", args: ["todos"], env: SESSION, fixtures: { ...TODOS, "auth.test": { ok: false, error: "invalid_auth" } }, check: has("stdout", `${C1}:${TS1}`) },
  { name: "todos: auth.test rate limited", args: ["todos"], env: SESSION, fixtures: { ...TODOS, "auth.test": { ok: false, __status: 429, __retryAfter: 1 } } },
  { name: "todos: every label lookup fails", args: ["todos"], env: SESSION, fixtures: { ...TODOS, "conversations.info": { ok: false, error: "channel_not_found" } }, check: has("stdout", `  ${C1}\n`) },
  { name: "todos: a team url with no trailing slash", args: ["todos", "--json"], env: SESSION, fixtures: { ...TODOS, "auth.test": { ...AUTH, url: "https://acme.slack.com" } } },
  {
    name: "todos: paged, cursor by cursor", args: ["todos", "--filter", "completed"], env: SESSION,
    fixtures: { ...TODOS, "saved.list": { __sequence: [saved([ITEMS[0]], "cur1"), saved([ITEMS[1]], ""), saved([ITEMS[3]])] } },
    check: all(body("saved.list", "token=xoxc-session&limit=50&filter=completed"), (o) => expect(o.requests.filter((r) => r.method === "saved.list").length).toBe(2)),
  },
  {
    name: "todos: 20 pages and still more", args: ["todos"], env: SESSION,
    fixtures: { ...TODOS, "saved.list": saved([item(C1, TS1)], "more") },
    check: has("stderr", "Note: read the first 20 items only (20 pages); the order covers those."),
  },
  { name: "todos: the session refuses an xoxp token", args: ["todos"], fixtures: { "saved.list": { ok: false, error: "invalid_auth" } }, check: all(exits(1), has("stderr", "saved.list requires a desktop app session token (xoxc-).")) },
  { name: "todos: the session wants its cookie", args: ["todos"], env: { SLACK_TOKEN: "xoxc-session" }, fixtures: { "saved.list": { ok: false, error: "not_authed" } }, check: has("stderr", "saved.list also requires the xoxd session cookie.") },
  { name: "todos: another Slack error", args: ["todos"], env: SESSION, fixtures: { "saved.list": { ok: false, error: "ratelimited_later" } }, check: has("stderr", "Slack error on saved.list: ratelimited_later") },
  { name: "todos: the answer is not JSON", args: ["todos"], env: SESSION, fixtures: { "saved.list": { __raw: "<html>", __status: 502 } }, check: has("stderr", "the answer (HTTP 502) is not JSON") },
  { name: "todos: items sorted by due, then newest", args: ["todos", "--json"], env: SESSION, fixtures: { ...TODOS, "saved.list": saved([item(C1, "1700000001.000000"), item(C1, "1700000003.000000"), item(C1, "1.5", { date_due: 5 }), item(C1, "2", { date_due: 3 }), item(C1, "1700000002.000000")]) } },
];

// ─────────────────────────────── todos writes ───────────────────────────────

const LINK1 = `https://acme.slack.com/archives/${C1}/p${TS1.replace(".", "")}`;
const WRITE: InlineFixtures = {
  ...PEOPLE,
  "auth.test": AUTH,
  "saved.list": saved([]),
  "conversations.info": CHANNEL,
  "conversations.list": { ok: true, channels: [{ id: C1, name: "general" }] },
  ...replies(C1, TS1, [{ user: "U00000001", ts: TS1, text: `deploy key 0123456789abcdef0123456789abcdef0123 ${"x".repeat(90)}\nmore` }]),
  "saved.add": { ok: true },
  "saved.update": { ok: true },
  "saved.delete": { ok: true },
};
const HAVE = (extra: Record<string, unknown> = {}): InlineFixtures => ({ ...WRITE, "saved.list": saved([item(C1, TS1, extra)]) });

const TODOS_GATE: Case[] = [
  // --due through schedule.rs's parsePostAt/fmtPostAt port: the gate's `Due:` line.
  { name: "todos add --due <unix>: the gate's due line", args: ["todos", "add", LINK1, "--due", "1800000000"], env: { ...SESSION, ...QUIET }, fixtures: WRITE, check: all(exits(1), has("stdout", "  Due:    ")) },
  { name: "todos add --due <ISO>: parsed as the JavaScript does", args: ["todos", "add", LINK1, "--due", "2026-11-01T18:00"], env: { ...SESSION, ...QUIET }, fixtures: WRITE, check: has("stdout", "  Due:    2026-11-01 18:00:00") },
  // --due as `new Date(…)` reads it beyond ISO 8601 (rs/src/js_date.rs).
  { name: "todos add --due Dec 25 2026 10:00 PM", args: ["todos", "add", LINK1, "--due", "Dec 25 2026 10:00 PM"], env: { ...SESSION, ...QUIET }, fixtures: WRITE, check: has("stdout", "  Due:    2026-12-25 22:00:00 GMT+9") },
  { name: "todos add --due 12/25/2026", args: ["todos", "add", LINK1, "--due", "12/25/2026"], env: { ...SESSION, ...QUIET }, fixtures: WRITE, check: has("stdout", "  Due:    2026-12-25 00:00:00 GMT+9") },
  { name: "todos add --due <ISO with Z>", args: ["todos", "add", LINK1, "--due", "2026-11-01T09:00:00Z"], env: { ...SESSION, ...QUIET }, fixtures: WRITE, check: has("stdout", "  Due:    ") },
  { name: "todos edit --due <ISO>", args: ["todos", "edit", LINK1, "--due", "2026-11-01 18:00"], env: { ...SESSION, ...QUIET }, fixtures: HAVE(), check: has("stdout", "  Due:    ") },
  { name: "todos add: the preview", args: ["todos", "add", LINK1], env: SESSION, fixtures: WRITE, check: all(exits(1), has("stdout", "  Action: add as a to-do"), has("stderr", "Rerun with --code="), notWritten("saved.add")) },
  { name: "todos add --saved: the preview", args: ["todos", "add", "#general:1700000000.000100", "--saved"], env: SESSION, fixtures: WRITE, check: has("stdout", "a saved item (no checkbox)") },
  { name: "todos add: a wrong code", args: ["todos", "add", LINK1, "--code", "zzzz"], env: SESSION, fixtures: WRITE, check: has("stderr", "Code mismatch (got zzzz, expected ") },
  { name: "todos add: an empty code", args: ["todos", "add", LINK1, "--code="], env: SESSION, fixtures: WRITE, check: has("stderr", "Code mismatch (got , expected ") },
  { name: "todos add: two codes", args: ["todos", "add", LINK1, "--code", "a", "--code", "b"], env: SESSION, fixtures: WRITE, check: has("stderr", "Code mismatch (got a,b, expected ") },
  { name: "todos add: already a to-do", args: ["todos", "add", LINK1], env: SESSION, fixtures: HAVE(), check: all(exits(1), has("stderr", "already in your To-dos (to_do)")) },
  { name: "todos add: already done", args: ["todos", "add", LINK1], env: SESSION, fixtures: HAVE({ date_completed: 5 }), check: has("stderr", "(done)") },
  { name: "todos add: already saved, no state", args: ["todos", "add", LINK1], env: SESSION, fixtures: HAVE({ todo_state: "" }), check: has("stderr", "(saved)") },
  { name: "todos add: found in the third view", args: ["todos", "add", LINK1], env: SESSION, fixtures: { ...WRITE, "saved.list": { __sequence: [saved([]), saved([item(C1, "9.9")], "c2"), saved([]), saved([item(C1, TS1, { todo_state: "completed" })])] } }, check: has("stderr", "(done)") },
  { name: "todos add: not checked past 1000 items", args: ["todos", "add", LINK1], env: SESSION, fixtures: { ...WRITE, "saved.list": saved([], "more") }, check: has("stdout", "  Note:   not checked beyond the first 1000 saved items") },
  { name: "todos add: no ts in the target", args: ["todos", "add", "#general"], env: SESSION, fixtures: WRITE, check: all(exits(2), has("stderr", "a To-do points at a message"), noRequests) },
  { name: "todos add: a channel permalink", args: ["todos", "add", `https://acme.slack.com/archives/${C1}`], env: SESSION, fixtures: WRITE, check: exits(2) },
  { name: "todos add: a bad ISO ts", args: ["todos", "add", "#general:2026-01-01T00:00:00"], env: SESSION, fixtures: WRITE, check: all(exits(1), has("stderr", "Invalid message timestamp")) },
  { name: "todos add: an ISO ts", args: ["todos", "add", "#general:2023-11-14T22:13:20.000100"], env: SESSION, fixtures: WRITE, check: exits(1) },
  { name: "todos add: an unknown channel", args: ["todos", "add", "#nope:1700000000.000100"], env: SESSION, fixtures: WRITE, check: all(exits(1), has("stderr", "channel not found: #nope")) },
  { name: "todos add: nothing readable", args: ["todos", "add", LINK1], env: SESSION, fixtures: { ...PEOPLE, "saved.list": saved([]) }, check: all(has("stdout", "(message not readable)"), has("stdout", "  For:    (your own To-dos)")) },
  { name: "todos add: --due that is no date", args: ["todos", "add", LINK1, "--due", "tomorrow"], env: SESSION, fixtures: WRITE, check: all(exits(2), has("stderr", 'cannot parse --due "tomorrow"'), noRequests) },
  { name: "todos add: --due twice", args: ["todos", "add", LINK1, "--due", "1800000000", "--due", "1900000000"], env: SESSION, fixtures: WRITE, check: all(exits(2), has("stderr", '"1800000000,1900000000"')) },
  { name: "todos done: the preview", args: ["todos", "done", LINK1], env: SESSION, fixtures: HAVE({ date_due: PAST }), check: all(has("stdout", "  Action: mark done"), has("stdout", "OVERDUE")) },
  { name: "todos complete --undo: the preview", args: ["todos", "complete", LINK1, "--undo"], env: SESSION, fixtures: HAVE({ state: "completed" }), check: all(has("stdout", "NOT done (reopen)"), body("saved.list", "filter=completed")) },
  { name: "todos done: not a to-do", args: ["todos", "done", LINK1], env: SESSION, fixtures: WRITE, check: all(exits(1), has("stderr", "that message is not in your To-dos")) },
  { name: "todos done: past 1000 items", args: ["todos", "done", LINK1], env: SESSION, fixtures: { ...WRITE, "saved.list": saved([], "more") }, check: all(exits(1), has("stderr", "not found in the first 1000 saved items")) },
  { name: "todos edit: nothing to edit", args: ["todos", "edit", LINK1], env: SESSION, fixtures: HAVE(), check: all(exits(2), has("stderr", "nothing to edit")) },
  { name: "todos edit --no-todo: nothing to edit", args: ["todos", "edit", LINK1, "--no-todo"], env: SESSION, fixtures: HAVE(), check: exits(2) },
  { name: "todos edit --due none --saved: the preview", args: ["todos", "edit", LINK1, "--due", "none", "--saved"], env: SESSION, fixtures: HAVE({ date_due: FUTURE }), check: all(has("stdout", "  Kind:   saved item (no checkbox)"), has("stdout", "(clear the due date)")) },
  { name: "todos edit --todo: the preview", args: ["todos", "edit", LINK1, "--todo"], env: SESSION, fixtures: HAVE({ todo_state: "saved" }), check: has("stdout", "  Kind:   to-do") },
  { name: "todos rm: the preview", args: ["todos", "rm", LINK1], env: SESSION, fixtures: HAVE(), check: has("stdout", "REMOVE from your To-dos") },
  { name: "todos remove: auth.test fails", args: ["todos", "remove", LINK1], env: SESSION, fixtures: { ...HAVE(), "auth.test": { ok: false, error: "invalid_auth" } }, check: has("stdout", "  For:    (your own To-dos)") },
  { name: "todos delete: a DM with alice", args: ["todos", "delete", `#${D1}:${TS2}`], env: SESSION, fixtures: { ...WRITE, "saved.list": saved([item(D1, TS2)]), "conversations.info": IM("U00000001") }, check: has("stdout", "  Where:  @Alice") },
].map(q);

const TODOS_CLOCK: Case[] = [
  { name: "todos rm: the clock under the preview", args: ["todos", "rm", LINK1], env: { ...SESSION, SLACK_QUIET_START: "0", SLACK_QUIET_END: "24" }, fixtures: HAVE(), check: all(has("stdout", "🕐 <now> (Asia/Tokyo, sender — recipient's timezone unknown)"), has("stdout", "⚠ QUIET HOURS")) },
  { name: "todos add: never quiet hours", args: ["todos", "add", LINK1], env: { ...SESSION, SLACK_QUIET_START: "5", SLACK_QUIET_END: "5" }, fixtures: WRITE, check: has("stdout", "🕐 <now>") },
];

const TODOS_WRITTEN: Case[] = [
  { name: "todos add: written", args: ["todos", "add", LINK1], env: SESSION, fixtures: WRITE, check: all(exits(0), has("stdout", "✓ Added to your To-dos\n"), body("saved.add", "item_type=message&item_id=C00000001&ts=1700000000.000100&todo_state=to_do")) },
  { name: "todos add --saved --due <unix>: written", args: ["todos", "add", LINK1, "--saved", "--due", "1800000000"], env: SESSION, fixtures: WRITE, check: all(has("stdout", "(due 2027-01-15 17:00)"), body("saved.add", "todo_state=saved&date_due=1800000000")) },
  { name: "todos add --due 0000000000: no due", args: ["todos", "add", LINK1, "--due", "0000000000"], env: SESSION, fixtures: WRITE, check: has("stdout", "✓ Added to your To-dos\n") },
  { name: "todos done: written", args: ["todos", "done", LINK1], env: SESSION, fixtures: HAVE(), check: all(has("stdout", "✓ Marked done"), body("saved.update", "mark=completed")) },
  { name: "todos done --undo: written", args: ["todos", "done", LINK1, "--undo"], env: SESSION, fixtures: HAVE({ todo_state: "completed" }), check: all(has("stdout", "✓ Reopened"), body("saved.update", "mark=uncompleted")) },
  { name: "todos edit --due none --todo: written", args: ["todos", "edit", LINK1, "--due", "none", "--todo"], env: SESSION, fixtures: HAVE(), check: all(has("stdout", "✓ Updated"), body("saved.update", "todo_state=to_do&date_due=0")) },
  { name: "todos edit --due <unix>: written", args: ["todos", "edit", LINK1, "--due", "1800000000"], env: SESSION, fixtures: HAVE(), check: body("saved.update", "&date_due=1800000000") },
  { name: "todos rm: written", args: ["todos", "rm", LINK1], env: SESSION, fixtures: HAVE(), check: all(has("stdout", "✓ Removed from your To-dos"), wrote("saved.delete")) },
  { name: "todos rm: Slack refuses", args: ["todos", "rm", LINK1], env: SESSION, fixtures: { ...HAVE(), "saved.delete": { ok: false, error: "item_not_found" } }, check: all(exits(1), has("stderr", "Slack error on saved.delete: item_not_found")) },
];

// ─────────────────────────────── drafts ───────────────────────────────

const rt = (...elements: unknown[]) => [{ type: "rich_text", elements: [{ type: "rich_text_section", elements }] }];
const DRAFTS_LIST = {
  ok: true,
  drafts: [
    { id: "Dr001", destinations: [{ channel_id: C1 }], blocks: rt({ type: "text", text: "Hi <@U00000001> and <@U00000003|c> on <!date^1700000000^{date}|x>\nline 2 " }), date_created: 1700000000, last_updated_ts: "1700000500.000100" },
    { id: "Dr002", channel_id: D1, text: "plain text, no blocks", date_created: "1700000600", is_sent: true },
    { id: "Dr003", destinations: [{ channel_id: D2 }], blocks: rt({ type: "link", url: "https://x.example" }, { type: "text", text: " " }, { type: "link", url: "https://y.example", text: "Y" }) },
    { id: "Dr004", destinations: [{ channel_id: C1 }], text: "gone", is_deleted: true },
    { id: 5, blocks: [] },
    "junk",
  ],
};
const DRAFTS: InlineFixtures = {
  ...PEOPLE,
  "drafts.list": DRAFTS_LIST,
  "auth.test": AUTH,
  "conversations.info": { __sequence: [CHANNEL, IM("U00000001"), IM(ME)] },
  "conversations.list": { ok: true, channels: [{ id: C1, name: "general" }] },
  "drafts.create": { ok: true, draft: { id: "Dr009" } },
  "drafts.update": { ok: true, draft: { id: "Dr001" } },
  "drafts.delete": { ok: true },
};

const DRAFTS_READ: Case[] = [
  { name: "drafts: none pending", args: ["drafts"], env: SESSION, fixtures: { "drafts.list": { ok: true, drafts: [{ id: "x", is_sent: true }] } }, check: has("stdout", "No pending drafts. Run with --all to include sent.\n") },
  { name: "drafts ls --all: none", args: ["drafts", "ls", "--all"], env: SESSION, fixtures: { "drafts.list": { ok: true } }, check: has("stdout", "No drafts.\n") },
  { name: "drafts: the pending ones", args: ["drafts"], env: SESSION, fixtures: DRAFTS, check: all(exits(0), has("stdout", "-- Dr001  #general  [2023-11-14 22:13:20]"), has("stdout", "-- Dr003  @Alice  [?]")) },
  { name: "drafts list -a: sent ones too", args: ["drafts", "list", "-a"], env: SESSION, fixtures: DRAFTS, check: has("stdout", "  [SENT]") },
  { name: "drafts: under messages", args: ["drafts"], env: SESSION, fixtures: { ...DRAFTS, "drafts.list": { ok: true, messages: DRAFTS_LIST.drafts } } },
  { name: "drafts: session auth.test fails", args: ["drafts"], env: SESSION, fixtures: { ...DRAFTS, "auth.test": { ok: false, error: "invalid_auth" } } },
  { name: "drafts: the list fails", args: ["drafts"], fixtures: { "drafts.list": { ok: false, error: "invalid_auth" } }, check: all(exits(1), has("stderr", "drafts.list requires a desktop app session token")) },
  { name: "drafts get: found", args: ["drafts", "get", "Dr001"], env: SESSION, fixtures: DRAFTS, check: all(has("stdout", "id:      Dr001\nchannel: #general  (C00000001)\ncreated: 2023-11-14 22:13:20\nupdated: 2023-11-14 22:21:40\nstatus:  pending\n---\n")) },
  { name: "drafts get: a numeric id, no times", args: ["drafts", "get", "5"], env: SESSION, fixtures: DRAFTS, check: has("stdout", "updated: NaN-NaN-NaN NaN:NaN:NaN") },
  { name: "drafts get: the deleted one too", args: ["drafts", "get", "Dr004"], env: SESSION, fixtures: DRAFTS },
  { name: "drafts get undefined: a draft without an id", args: ["drafts", "get", "undefined"], env: SESSION, fixtures: { ...DRAFTS, "drafts.list": { ok: true, drafts: [{ text: "no id" }] } }, check: has("stdout", "id:      undefined") },
  { name: "drafts get: not found", args: ["drafts", "get", "Dr404"], env: SESSION, fixtures: DRAFTS, check: all(exits(1), has("stderr", "Draft not found: Dr404")) },
];

const DRAFTS_WRITE: Case[] = [
  { name: "drafts new: no text", args: ["drafts", "new", "#general"], env: SESSION, fixtures: DRAFTS, check: all(exits(2), has("stderr", "Usage: slack drafts new <#channel|@user> <text>"), noRequests) },
  { name: "drafts new: a URL running into text after it", args: ["drafts", "new", "#general", "see https://x.example/内容"], env: SESSION, fixtures: DRAFTS, check: all(exits(1), has("stderr", "Ambiguous URL boundary"), noRequests) },
  { name: "drafts new: a URL glued before is fine", args: ["drafts", "save", C1, "see:https://x.example/a.", "now"], env: SESSION, fixtures: DRAFTS, check: all(exits(0), has("stdout", "✓ Draft created (id: Dr009)"), body("drafts.create", "client_msg_id=<uuid>&destinations=")) },
  { name: "drafts new: --allow-url-adjacent warns", args: ["drafts", "new", "#general", "see https://x.example/内容", "--allow-url-adjacent"], env: SESSION, fixtures: DRAFTS, check: has("stderr", "⚠ Warning: Ambiguous URL boundary") },
  { name: "drafts new: links and labels", args: ["drafts", "new", "#general", "a <https://y.example|Y> b <https://z.example> (see https://w.example/x)."], env: SESSION, fixtures: DRAFTS },
  { name: "drafts new: no draft id back", args: ["drafts", "new", "#general", "hi"], env: SESSION, fixtures: { ...DRAFTS, "drafts.create": { ok: true } }, check: has("stdout", "(id: ?)") },
  { name: "drafts new: an unknown channel", args: ["drafts", "new", "#nope", "hi"], env: SESSION, fixtures: { ...DRAFTS, "conversations.list": { ok: true, channels: [] } }, check: all(exits(1), has("stderr", "channel not found: #nope")) },
  { name: "drafts new: Slack refuses", args: ["drafts", "new", C1, "hi"], env: SESSION, fixtures: { ...DRAFTS, "drafts.create": { ok: false, error: "invalid_blocks" } }, check: all(exits(1), has("stderr", "Slack error on drafts.create: invalid_blocks")) },
  { name: "drafts edit: no text", args: ["drafts", "edit", "Dr001"], env: SESSION, fixtures: DRAFTS, check: all(exits(2), has("stderr", "Usage: slack drafts edit <id> <new-text>")) },
  { name: "drafts edit: the preview", args: ["drafts", "edit", "Dr001", "new", "text"], env: SESSION, fixtures: DRAFTS, check: all(exits(1), has("stdout", "--- Current draft"), has("stdout", "  From: @me (U00000009) — Acme"), notWritten("drafts.update")) },
  { name: "drafts update: not found", args: ["drafts", "update", "Dr404", "x"], env: SESSION, fixtures: DRAFTS, check: all(exits(1), has("stderr", "Draft not found: Dr404")) },
  { name: "drafts edit: auth.test fails", args: ["drafts", "edit", "Dr002", "x"], env: SESSION, fixtures: { ...DRAFTS, "auth.test": { ok: false, error: "nope" } }, check: has("stdout", "(unknown — auth.test failed)") },
  { name: "drafts delete: the preview", args: ["drafts", "delete", "Dr001"], env: SESSION, fixtures: DRAFTS, check: all(exits(1), has("stdout", "─-- Deleting draft"), has("stdout", "  id: Dr001")) },
  { name: "drafts rm: not found", args: ["drafts", "rm", "nope"], env: SESSION, fixtures: DRAFTS, check: all(exits(1), has("stderr", "Draft not found: nope")) },
  { name: "drafts rm: a wrong code", args: ["drafts", "rm", "Dr003", "--code", "0000"], env: SESSION, fixtures: DRAFTS, check: has("stderr", "Code mismatch (got 0000, ") },
].map(q);

const DRAFTS_CLOCK: Case[] = [
  { name: "drafts edit: the clock under the preview", args: ["drafts", "edit", "Dr001", "x"], env: { ...SESSION, SLACK_QUIET_START: "0", SLACK_QUIET_END: "24" }, fixtures: DRAFTS, check: has("stdout", "🕐 <now>") },
];

const DRAFTS_WRITTEN: Case[] = [
  { name: "drafts edit: written", args: ["drafts", "edit", "Dr001", "new", "https://x.example/a."], env: SESSION, fixtures: DRAFTS, check: all(exits(0), has("stdout", "✓ Draft updated (id: Dr001)"), body("drafts.update", "draft_id=Dr001&client_last_updated_ts=<now>&destinations=")) },
  { name: "drafts edit: written, no id back", args: ["drafts", "edit", "Dr002", "x"], env: SESSION, fixtures: { ...DRAFTS, "drafts.update": { ok: true, draft: "x" } }, check: has("stdout", "(id: ?)") },
  { name: "drafts delete: written", args: ["drafts", "delete", "Dr003"], env: SESSION, fixtures: DRAFTS, check: all(has("stdout", "✓ Draft deleted (id: Dr003)"), body("drafts.delete", "draft_id=Dr003&client_last_updated_ts=<now>")) },
  { name: "drafts delete: Slack refuses", args: ["drafts", "delete", "Dr003"], env: SESSION, fixtures: { ...DRAFTS, "drafts.delete": { ok: false, error: "draft_not_found" } }, check: all(exits(1), has("stderr", "Slack error on drafts.delete: draft_not_found")) },
];

// ─────────────────────────────── lists ───────────────────────────────

const BOT = "xoxb-lists-bot";
const BOT_ENV = { SLACK_BOT_TOKEN: BOT };
const BOT_AUTH = { ok: true, team_id: "T00000001", user_id: "U0000000B", user: "listbot", bot_id: "B00000001", team: "Acme", url: "https://acme.slack.com/", __headers: { "x-oauth-scopes": "lists:read,lists:write" } };
const SCHEMA = [
  { id: "Col001", key: "col1", name: "Title", type: "text", is_primary_column: true },
  { id: "Col002", key: "col2", name: "状態", type: "select", options: { choices: [{ value: "Opt1", label: "todo" }, { value: "Opt2", label: "done" }, { value: 7 }] } },
  { id: "Col003", key: "col3", name: "Points", type: "number" },
  { id: "Col004", key: "todo_completed", name: "Completed", type: "todo_completed" },
  { id: "Col005", key: "col5", name: "", type: "rating" },
  { id: "Col006", key: "col6", name: "Owner", type: "user" },
  { id: "Col007", key: "col7", name: "Link", type: "link" },
  { id: "Col008", key: "col8", name: "When", type: "date" },
];
const LIST_ID = "F0000LIST1";
const LIST_URL = `https://acme.slack.com/lists/T00000001/${LIST_ID}`;
const RECORDS = [
  { id: "Rec001", fields: [{ key: "col1", text: "Buy milk" }, { column_id: "Col002", value: ["Opt1", { name: "x" }, { text: 5 }, null] }, { key: "col3", number: [3] }, { key: "col4", value: true }, { key: "x", value: "" }, "junk", { key: "col6", user: ["U00000001"], text: "" }] },
  { id: 5, fields: [] },
  "not-a-record",
  { fields: [{ column_id: "C9", select: { a: [1, -0, 1e21] } }, { checkbox: false }] },
];
const LISTS: InlineFixtures = {
  "lists.records.list": { ok: true, records: RECORDS },
  "slackLists.items.list": { ok: true, items: RECORDS.slice(0, 2), list: { id: LIST_ID, list_metadata: { schema: SCHEMA } } },
  "auth.test": BOT_AUTH,
  "slackLists.create": { ok: true, list_id: LIST_ID },
  "slackLists.items.create": { ok: true, item: { id: "Rec009" } },
  "slackLists.items.update": { ok: true },
  "slackLists.access.set": { ok: true },
};

const LISTS_READ: Case[] = [
  { name: "lists <id>: rows", args: ["lists", LIST_ID], env: SESSION, fixtures: LISTS, check: all(exits(0), has("stdout", "Rec001  col1=Buy milk | Col002=Opt1, x, 5 | col3=[3] | col4=true | col6=[\"U00000001\"]\n")) },
  { name: "lists <url> --format jsonl", args: ["lists", LIST_URL, "--format", "jsonl"], env: SESSION, fixtures: LISTS, check: has("stdout", '{"id":"Rec001"') },
  { name: "lists <url> --json -l 2", args: ["lists", `https://acme.slack.com/lists/${LIST_ID}`, "--json", "-l", "2"], env: SESSION, fixtures: LISTS },
  { name: "lists: paged up to the limit", args: ["lists", LIST_ID, "--limit", "3"], env: SESSION, fixtures: { ...LISTS, "lists.records.list": { __sequence: [{ ok: true, records: RECORDS.slice(0, 2), response_metadata: { next_cursor: "n1" } }, { ok: true, items: RECORDS.slice(2), response_metadata: { next_cursor: "n2" } }, { ok: true, records: [] }] } }, check: body("lists.records.list", "token=xoxc-session&list_id=F0000LIST1&limit=200") },
  { name: "lists: a negative limit", args: ["lists", LIST_ID, "--limit", "-1"], env: SESSION, fixtures: LISTS },
  // Given twice: NaN, which reads every page and slices to nothing (rs/src/cli.rs number).
  { name: "lists: a limit given twice", args: ["lists", LIST_ID, "-l", "1", "-l", "2"], env: SESSION, fixtures: LISTS },
  { name: "lists: not a list", args: ["lists", "https://acme.slack.com/archives/C1"], env: SESSION, fixtures: LISTS, check: all(exits(1), has("stderr", "Not a list ID or list URL: https://acme.slack.com/archives/C1\nExpected F…"), noRequests) },
  { name: "lists: the session refuses", args: ["lists", LIST_ID], fixtures: { "lists.records.list": { ok: false, error: "not_authed" } }, check: has("stderr", "lists.records.list requires a desktop app session token") },
  { name: "lists: missing_scope, friendly", args: ["lists", LIST_ID], env: SESSION, fixtures: { "lists.records.list": { ok: false, error: "missing_scope" } }, check: has("stderr", "Error: token lacks the the required scope (needed for lists.records.list)") },
  { name: "lists --as-bot: rows", args: ["lists", LIST_ID, "--as-bot"], env: BOT_ENV, fixtures: LISTS, check: all(exits(0), body("slackLists.items.list", '{"list_id":"F0000LIST1","limit":200}')) },
  { name: "lists --as-bot: no bot token", args: ["lists", LIST_ID, "--as-bot"], fixtures: LISTS, check: all(exits(1), has("stderr", "needs a bot token (xoxb-) — none was found."), noRequests) },
  { name: "lists --as-bot: missing_scope", args: ["lists", LIST_ID, "--as-bot"], env: BOT_ENV, fixtures: { "slackLists.items.list": { ok: false, error: "missing_scope" } }, check: has("stderr", "lacks the lists:read scope") },
];

const LISTS_GATE: Case[] = [
  { name: "lists create: the preview", args: ["lists", "create", "Groceries", "--col", "Item", "--col", "状態:select:todo, doing ,done", "--col", "Who:user", "--todo"], env: BOT_ENV, fixtures: LISTS, check: all(exits(1), has("stdout", "  column:  状態 (select: todo/doing/done)"), has("stdout", "  From:    @listbot (U0000000B) — Acme [as bot]")) },
  { name: "lists create: no columns", args: ["lists", "create", "x"], env: BOT_ENV, fixtures: LISTS, check: all(exits(1), has("stderr", "at least one --col is required"), noRequests) },
  { name: "lists create: a primary that is not text", args: ["lists", "create", "x", "--col", "n:number"], env: BOT_ENV, fixtures: LISTS, check: has("stderr", "must be text, got number") },
  { name: "lists create: an unknown type", args: ["lists", "create", "x", "--col", "a:rating"], env: BOT_ENV, fixtures: LISTS, check: has("stderr", 'unknown type "rating"') },
  { name: "lists create: no bot token", args: ["lists", "create", "x", "--col", "a"], fixtures: LISTS, check: all(exits(1), has("stderr", "Slack List writes go through the public slackLists.* API"), noRequests) },
  { name: "lists create: the bot lacks lists:write", args: ["lists", "create", "x", "--col", "a"], env: BOT_ENV, fixtures: { ...LISTS, "auth.test": { ...BOT_AUTH, __headers: { "x-oauth-scopes": "chat:write" } } }, check: all(exits(1), has("stderr", "lacks the lists:write scope")) },
  { name: "lists create: auth.test fails", args: ["lists", "create", "x", "--col", "a"], env: BOT_ENV, fixtures: { ...LISTS, "auth.test": { ok: false, error: "invalid_auth" } }, check: has("stdout", "(unknown — auth.test failed) [as bot]") },
  { name: "lists add: the preview", args: ["lists", "add", LIST_URL, "Buy eggs", "--set", "状態=done", "--set", "Points= 12 ", "--set", "Owner=U00000001", "--set", "Link=https://x.example", "--set", "When=2026-12-03"], env: BOT_ENV, fixtures: LISTS, check: all(exits(1), has("stdout", "  状態       done\n"), has("stdout", "  Title    Buy eggs\n")) },
  { name: "lists add: an unknown column", args: ["lists", "add", LIST_ID, "x", "--set", "Nope=1"], env: BOT_ENV, fixtures: LISTS, check: all(exits(1), has("stderr", 'no column "Nope" in this list (columns: Title, 状態, Points, Completed, col5, Owner, Link, When)')) },
  { name: "lists add: not an option", args: ["lists", "add", LIST_ID, "x", "--set", "col2=maybe"], env: BOT_ENV, fixtures: LISTS, check: has("stderr", '"maybe" is not an option of 状態 (options: todo, done, 7)') },
  { name: "lists add: not a number", args: ["lists", "add", LIST_ID, "x", "--set", "Points=1_000"], env: BOT_ENV, fixtures: LISTS, check: has("stderr", 'Points: "1_000" is not a number') },
  { name: "lists add: a column the CLI cannot write", args: ["lists", "add", LIST_ID, "x", "--set", "Col005=3"], env: BOT_ENV, fixtures: LISTS, check: has("stderr", "writing a rating column () from the CLI is not supported") },
  { name: "lists add: --set without =", args: ["lists", "add", LIST_ID, "x", "--set", "oops"], env: BOT_ENV, fixtures: LISTS, check: has("stderr", "--set expects name=value, got: oops") },
  { name: "lists add: no schema", args: ["lists", "add", LIST_ID, "x"], env: BOT_ENV, fixtures: { ...LISTS, "slackLists.items.list": { ok: true, list: { schema: [] } } }, check: has("stderr", "could not read the column schema of list F0000LIST1") },
  { name: "lists add: not a list", args: ["lists", "add", "nope", "x"], env: BOT_ENV, fixtures: LISTS, check: all(exits(1), has("stderr", "Not a list ID or list URL: nope\n"), noRequests) },
  { name: "lists set: the preview", args: ["lists", "set", LIST_ID, "Rec001", "--done", "--set", "Title=Milk"], env: BOT_ENV, fixtures: LISTS, check: all(exits(1), has("stdout", "  row:     Rec001"), has("stdout", "  Completed true")) },
  { name: "lists set --no-done: the preview", args: ["lists", "set", LIST_ID, "Rec001", "--no-done"], env: BOT_ENV, fixtures: LISTS, check: has("stdout", "  Completed false") },
  { name: "lists set: nothing to set", args: ["lists", "set", LIST_ID, "Rec001"], env: BOT_ENV, fixtures: LISTS, check: all(exits(1), has("stderr", "nothing to set")) },
  { name: "lists set --done: not a todo list", args: ["lists", "set", LIST_ID, "Rec001", "--done"], env: BOT_ENV, fixtures: { ...LISTS, "slackLists.items.list": { ok: true, list: { metadata: { schema: SCHEMA.slice(0, 3) } } } }, check: has("stderr", "has no Completed column") },
  { name: "lists set: a checkbox that is not true or false", args: ["lists", "set", LIST_ID, "Rec001", "--set", "Completed=yes"], env: BOT_ENV, fixtures: LISTS, check: has("stderr", 'Completed: expected true or false, got "yes"') },
  { name: "lists share: the preview", args: ["lists", "share", LIST_ID, "--user", "U00000001", "--user", "U00000002"], env: BOT_ENV, fixtures: LISTS, check: all(exits(1), has("stdout", "  users:   U00000001, U00000002\n  access:  write\n")) },
  { name: "lists share --channel --level owner", args: ["lists", "share", LIST_ID, "--channel", C1, "--level", "owner"], env: BOT_ENV, fixtures: LISTS, check: all(exits(1), has("stderr", "only a user can be made owner"), noRequests) },
  { name: "lists share: both kinds", args: ["lists", "share", LIST_ID, "--channel", C1, "--user", "U1"], env: BOT_ENV, fixtures: LISTS, check: has("stderr", "pass --user or --channel") },
  { name: "lists share: neither", args: ["lists", "share", LIST_ID], env: BOT_ENV, fixtures: LISTS, check: has("stderr", "pass --user or --channel") },
  { name: "lists share --channel: the preview", args: ["lists", "share", LIST_ID, "--channel", C1, "--level", "read"], env: BOT_ENV, fixtures: LISTS, check: has("stdout", "  channels: C00000001\n") },
  { name: "lists share --level owner: the preview", args: ["lists", "share", LIST_ID, "--user", "U00000001", "--level", "owner"], env: BOT_ENV, fixtures: LISTS, check: has("stdout", "⚠ transfers ownership") },
].map(q);

const LISTS_WRITTEN: Case[] = [
  { name: "lists create: written", args: ["lists", "create", "Groceries", "--col", "Item", "--col", "S:select:a,b,c,d,e,f,g,h,i,j,k,l", "--todo"], env: BOT_ENV, fixtures: LISTS, check: all(exits(0), has("stdout", `✓ Created list Groceries  (${LIST_ID})\n${LIST_URL}\n`), body("slackLists.create", '"todo_mode":true')) },
  { name: "lists create: written, no url", args: ["lists", "create", "G", "--col", "Item"], env: BOT_ENV, fixtures: { ...LISTS, "slackLists.create": { ok: true, list: { id: 7 } }, "auth.test": { __sequence: [BOT_AUTH, BOT_AUTH, { ok: true, url: 5, team_id: "T1" }] } }, check: has("stdout", "✓ Created list G  (7)\n7\n") },
  { name: "lists create: Slack refuses", args: ["lists", "create", "G", "--col", "Item"], env: BOT_ENV, fixtures: { ...LISTS, "slackLists.create": { ok: false, error: "missing_scope" } }, check: all(exits(1), has("stderr", "lacks the lists:write scope (needed for slackLists.create)")) },
  { name: "lists add: written", args: ["lists", "add", LIST_ID, "Buy eggs", "--set", "Points=-0", "--set", "状態=Opt2"], env: BOT_ENV, fixtures: LISTS, check: all(has("stdout", "✓ Added row Rec009  Buy eggs"), body("slackLists.items.create", '{"column_id":"Col003","number":[0]}')) },
  { name: "lists set: written", args: ["lists", "set", LIST_ID, "Rec001", "--done"], env: BOT_ENV, fixtures: LISTS, check: all(has("stdout", "✓ Updated row Rec001"), body("slackLists.items.update", '"cells":[{"row_id":"Rec001","column_id":"Col004","checkbox":true}]')) },
  { name: "lists share: written", args: ["lists", "share", LIST_ID, "--channel", C1, "--level", "read"], env: BOT_ENV, fixtures: LISTS, check: all(has("stdout", "✓ Granted read on F0000LIST1 to C00000001"), body("slackLists.access.set", '{"list_id":"F0000LIST1","access_level":"read","channel_ids":["C00000001"]}')) },
];

// Rate limits, other answers, profiles and the arguments yargs reads.
const MORE: Case[] = [
  { name: "todos: saved.list rate limited, waited out", args: ["todos"], env: SESSION, fixtures: { ...TODOS, "saved.list": { __sequence: [{ ok: false, __status: 429, __retryAfter: 0 }, saved(ITEMS)] } }, check: has("stderr", "slack: Slack rate limited on saved.list — retry after 0s — waiting\n") },
  { name: "todos: ratelimited in the body, past the budget", args: ["todos"], env: { ...SESSION, SLACK_RATELIMIT_WAIT_SEC: "0" }, fixtures: { "saved.list": { ok: false, error: "ratelimited" } }, check: all(exits(1), has("stderr", "Slack rate limited on saved.list — retry after 60s")) },
  { name: "todos: the author's lookup rate limited", args: ["todos"], env: SESSION, fixtures: { ...TODOS, "users.info__user=U00000002": { __sequence: [{ ok: false, __status: 429, __retryAfter: 0 }, user("U00000002", "bob", { real_name: "Bob" })] } } },
  { name: "todos: a label lookup that is not JSON", args: ["todos"], env: SESSION, fixtures: { ...TODOS, "conversations.info": { __raw: "<html>", __status: 502 } }, check: has("stdout", `  ${C1}\n`) },
  { name: "todos --filter archived", args: ["todos", "--filter", "archived", "--json"], env: SESSION, fixtures: TODOS, check: body("saved.list", "filter=archived") },
  { name: "todos -w <profile>: its token and cookie", args: ["-w", "acme-alice", "todos"], env: { SLACK_TOKEN: null }, files: PROFILES_FILE, fixtures: TODOS, check: (o) => expect(o.requests[0]?.cookie).toBe("d=xoxd-shared") },
  { name: "drafts -w <profile>: mentions looked up without the profile's cookie", args: ["-w", "acme-alice", "drafts"], env: { SLACK_TOKEN: null }, files: PROFILES_FILE, fixtures: DRAFTS },
  { name: "drafts new: words that look like numbers", args: ["drafts", "new", C1, "123", "4.50", "-0"], env: SESSION, fixtures: DRAFTS, check: body("drafts.create", "123+4.50+-0") },
  { name: "drafts edit: lines before and after", args: ["drafts", "edit", "Dr001", "one\ntwo"], env: { ...SESSION, ...QUIET }, fixtures: DRAFTS, check: has("stdout", "  Hi <@U00000001> and <@U00000003|c>") },
  { name: "drafts get: a label lookup that fails", args: ["drafts", "get", "Dr002"], env: SESSION, fixtures: { ...DRAFTS, "conversations.info": { ok: false, error: "channel_not_found" } }, check: has("stdout", `channel: ${D1}  (${D1})`) },
  { name: "lists --as-bot: paged with a cursor", args: ["lists", LIST_ID, "--as-bot"], env: BOT_ENV, fixtures: { ...LISTS, "slackLists.items.list": { __sequence: [{ ok: true, items: RECORDS.slice(0, 1), response_metadata: { next_cursor: "c 2" } }, { ok: true, items: RECORDS.slice(1, 2) }] } }, check: body("slackLists.items.list", '"limit":200') },
  { name: "lists: a cursor that is no string ends the paging", args: ["lists", LIST_ID], env: SESSION, fixtures: { ...LISTS, "lists.records.list": { ok: true, records: RECORDS.slice(0, 1), response_metadata: { next_cursor: 5 } } } },
];

sessionParity("parity: todos ls", TODOS_LS);
sessionParity("parity: todos write gates", TODOS_GATE);
// A --due past what a Date holds: the TypeScript's fmtPostAt dies on Intl's
// RangeError, under bun's uncaught-error report; the binary says it in one
// line, before any write.
native("native: todos --due past what a Date holds", [
  {
    name: "todos add --due 99999999999999", args: ["todos", "add", LINK1, "--due", "99999999999999"], env: { ...SESSION, ...QUIET }, fixtures: WRITE,
    expect: (o) => expect({ stdout: o.stdout, stderr: o.stderr, exit: o.exit, writes: o.requests.filter((r) => r.method.startsWith("saved.") && r.method !== "saved.list").length }).toEqual({ stdout: "", stderr: "RangeError: date value is not finite in DateTimeFormat format()\n", exit: 1, writes: 0 }),
  },
]);
sessionParity("parity: todos write gates with the clock", TODOS_CLOCK);
confirmed("parity: todos writes", TODOS_WRITTEN);
sessionParity("parity: drafts reads", DRAFTS_READ);
sessionParity("parity: drafts writes and gates", DRAFTS_WRITE);
sessionParity("parity: drafts gates with the clock", DRAFTS_CLOCK);
confirmed("parity: drafts written", DRAFTS_WRITTEN);
sessionParity("parity: lists reads", LISTS_READ);
sessionParity("parity: session APIs, more", MORE);
sessionParity("parity: lists gates", LISTS_GATE);
// The RegExp a mention id makes, as JavaScript builds it (here, one it cannot).
sessionParity("parity: drafts, what JavaScript itself decides", [
  { name: "drafts: a mention id the TypeScript makes a RegExp of", args: ["drafts"], env: SESSION, fixtures: { ...DRAFTS, "drafts.list": { ok: true, drafts: [{ id: "x", text: "hi <@U0000000(1>" }] } } },
]);
confirmed("parity: lists written", LISTS_WRITTEN);

// What still goes to the JavaScript.
const HANDED_BACK: Route[] = [
];
handedBack("parity: session APIs handed back", HANDED_BACK);

// sortTodos with a ts that is no number: the comparator's NaN is 0 (equal)
// to Array.prototype.sort, and both sorts are stable.
sessionParity("parity: todos, a ts that is no number", [
  { name: "todos: two undated items with a ts that is no number", args: ["todos", "--json"], env: SESSION, fixtures: { "saved.list": saved([item(C1, "x"), item(C1, "1.0")]) }, check: exits(0) },
  { name: "todos: undated items around one with no number", args: ["todos", "--json"], env: SESSION, fixtures: { "saved.list": saved([item(C1, "2.0"), item(C1, "x"), item(C1, "3.0"), item(C1, "1.0", { date_due: 1800000000 })]) }, check: exits(0) },
]);

// The plain List writes: a cell set by --set, and a share with users.
confirmed("parity: lists set and share, written", [
  { name: "lists set: --set, written", args: ["lists", "set", LIST_ID, "Rec001", "--set", "Points=12", "--set", "状態=done"], env: BOT_ENV, fixtures: LISTS, check: all(exits(0), has("stdout", "✓ Updated row Rec001\n"), body("slackLists.items.update", '{"list_id":"F0000LIST1","cells":[{"row_id":"Rec001","column_id":"Col003","number":[12]},{"row_id":"Rec001","column_id":"Col002","select":["Opt2"]}]}')) },
  { name: "lists share --user: written", args: ["lists", "share", LIST_URL, "--user", "U00000001", "--user", "U00000002"], env: BOT_ENV, fixtures: LISTS, check: all(exits(0), has("stdout", "✓ Granted write on F0000LIST1 to U00000001, U00000002\n"), body("slackLists.access.set", '{"list_id":"F0000LIST1","access_level":"write","user_ids":["U00000001","U00000002"]}')) },
  { name: "lists share --user --level owner: written", args: ["lists", "share", LIST_ID, "--user", "U00000001", "--level", "owner"], env: BOT_ENV, fixtures: LISTS, check: all(exits(0), body("slackLists.access.set", '"access_level":"owner","user_ids":["U00000001"]')) },
]);
