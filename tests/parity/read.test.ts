// Parity: reading messages. `read [target]` (alias `msgs`): a channel's or
// DM's history, a permalink's thread, an alias (`slack alias ls`) of either,
// `--unreplied`, text and jsonl; with no target, the overview of your
// conversations. `thread <target> <ts>` in every format and with `--since`
// (its targets are tests/parity/channels-users.test.ts's). `dump`, relative
// to now. See tests/parity/runner.ts for what a case compares.
//
// These prove the output writers of rs/src/writers.rs (slimMsg/slimFiles as
// jsonl, tsvLine, formatYmdHm) and the reads of rs/src/conversations.rs
// (history, replies, every page of a thread).
import { expect } from "../harness.ts";
import {
  AUTH, DEPLOY_MATCHES, PROFILES_FILE, USERS, all, answers, exits, handedBack, has, native, nativeWithRoot, onATerminal, parity, user,
  type Case, type InlineFixtures, type Outcome, type Route,
} from "./runner.ts";

/** The mock's key for a GET fixture with these params (tests/mock.ts). */
const k = (method: string, params: Record<string, string> = {}): string => {
  const parts = Object.keys(params).sort().map((p) => `${p}=${params[p]}`).join("&");
  return (parts ? `${method}__${parts}` : method).replace(/[^a-zA-Z0-9_.=&-]/g, "_");
};
const page = (field: string, items: unknown[], next?: unknown) => ({ ok: true, [field]: items, ...(next === undefined ? {} : { response_metadata: { next_cursor: next } }) });
const requested = (method: string, n: number) => (o: Outcome) => expect(o.requests.filter((r) => r.method === method).length).toBe(n);
const paramsOf = (method: string) => (o: Outcome) => o.requests.filter((r) => r.method === method).map((r) => r.params);
const noRequests = (o: Outcome) => expect(o.requests).toEqual([]);
const NOT_JSON = { __raw: "<html>bad gateway</html>" };

const ALL_TYPES = k("conversations.list", { limit: "200", types: "public_channel,private_channel,im,mpim" });
const NAMED = k("conversations.list", { limit: "200", types: "public_channel,private_channel", exclude_archived: "true" });
const IMS = k("conversations.list", { types: "im", limit: "200" });
const hist = (channel: string, limit: string) => k("conversations.history", { channel, limit });
const repl = (channel: string, ts: string, limit: string, cursor?: string) => k("conversations.replies", { channel, ts, limit, ...(cursor === undefined ? {} : { cursor }) });

// ─────────────────────────────── read <target> ───────────────────────────────

const PERMALINK = "https://acme.slack.com/archives/C00000002/p1700000000000100";
const THREAD_LINK = `${PERMALINK}?thread_ts=1699999999.000001&cid=C00000002`;
// What Slack returns: newest first. DEPLOY_MATCHES (search's fixtures) carry
// every part a message line has: mentions, dates, reactions, files, replies,
// shared messages, flattened line breaks.
const HISTORY = [...DEPLOY_MATCHES].reverse();
const WORLD: InlineFixtures = {
  ...USERS, ...AUTH,
  [NAMED]: page("channels", [{ id: "C00000001", name: "General" }, { id: "C00000002", name: "random" }]),
  [IMS]: page("channels", [{ id: "D00000001", user: "U00000001" }, { id: "D00000009", user: "U00000009" }]),
  [k("users.list", { limit: "200" })]: page("members", [{ id: "U00000001", name: "alice", profile: { display_name: "Alice" } }]),
  "conversations.history": { ok: true, messages: HISTORY },
  "conversations.replies": { ok: true, messages: [{ type: "message", user: "U00000001", ts: "1699999999.000001", text: "parent", reply_count: 1 }, { type: "message", user: "U00000002", ts: "1700000001.000200", text: "a reply", thread_ts: "1699999999.000001" }] },
};
const histParams = (channel: string, limit = "20") => (o: Outcome) => expect(paramsOf("conversations.history")(o)).toEqual([{ channel, limit }]);

// JSON a JS object literal cannot spell: `1.0`, integers past 2^53, -0,
// integer-like keys out of JS order, escapes.
const RAW_HISTORY = String.raw`{"ok":true,"messages":[{"b":1,"2":"two","ts":1.0,"user":"U00000001","text":"q\" \\ \u0001   ` + "\\ud83c\\udf89" + /* String.raw would respell the pair */ String.raw` \/","reply_count":12345678901234567890,"reply_users_count":-0,"latest_reply":{"1":"one","0":"zero"},"thread_ts":1e21,"reactions":[{"name":"x","count":1E-7,"users":[1.5,"U1"]}],"files":[{"id":"F1","name":null,"title":"t","size":1.0,"url_private":"u","permalink":"p"}]}]}`;

// Thread parents by you and by others, their last replies by you and by others.
const UNREPLIED: InlineFixtures = {
  ...WORLD,
  "conversations.history": { ok: true, messages: [
    { user: "U00000009", ts: "1700000006.000100", text: "mine, no replies" },
    { user: "U00000001", ts: "1700000005.000100", text: "theirs, no replies" },
    { user: "U00000001", ts: "1700000004.000100", text: "theirs, I answered", reply_count: 2 },
    { user: "U00000009", ts: "1700000003.000100", text: "mine, they answered", reply_count: "1" },
    { user: "U00000002", ts: 1700000002.5, text: "a numeric ts is not looked into", reply_count: 3 },
    { user: "U00000001", ts: "1700000001.000100", text: "replies that are gone", reply_count: 1 },
    { ts: "1700000000.000100", text: "no user at all" },
  ] },
  [repl("C00000001", "1700000004.000100", "200")]: { ok: true, messages: [{ user: "U00000001", ts: "1700000004.000100" }, { user: "U00000002", ts: "1700000004.000200" }, { user: "U00000009", ts: "1700000004.000300" }] },
  [repl("C00000001", "1700000003.000100", "200")]: { ok: true, messages: [{ user: "U00000009", ts: "1700000003.000100" }, { user: "U00000002", ts: "1700000003.000200" }] },
  [repl("C00000001", "1700000001.000100", "200")]: { ok: true, messages: [] },
};

const READ: Case[] = [
  { name: "read #general: the history, oldest first", args: ["read", "#general"], fixtures: WORLD, check: all(exits(0), has("stdout", "↪ shared message"), histParams("C00000001")) },
  { name: "msgs #general", args: ["msgs", "#general"], fixtures: WORLD },
  { name: "read C00000001 -n 5", args: ["read", "C00000001", "-n", "5"], fixtures: WORLD, check: histParams("C00000001", "5") },
  { name: "read C00000001 --limit=0", args: ["read", "C00000001", "--limit=0"], fixtures: WORLD, check: histParams("C00000001", "0") },
  { name: "read C00000001 -n 1.5: the limit as String() writes it", args: ["read", "C00000001", "-n", "1.5"], fixtures: WORLD, check: histParams("C00000001", "1.5") },
  { name: "read C00000001 -n -1", args: ["read", "C00000001", "-n", "-1"], fixtures: WORLD, check: histParams("C00000001", "-1") },
  { name: "read C00000001 -n 1e21", args: ["read", "C00000001", "-n", "1e21"], fixtures: WORLD, check: histParams("C00000001", "1e+21") },
  { name: "read C00000001 -n5", args: ["read", "C00000001", "-n5"], fixtures: WORLD },
  { name: "read #general --json", args: ["read", "#general", "--json"], fixtures: WORLD, check: all(has("stdout", '{"ts":"1700000000.000100","user":"U00000001","username":"alice"'), has("stdout", '"attachments":[{"shared":true')) },
  { name: "read #general --format jsonl", args: ["read", "#general", "--format", "jsonl"], fixtures: WORLD },
  { name: "read #general --format=jsonl -n 3", args: ["read", "#general", "--format=jsonl", "-n", "3"], fixtures: WORLD },
  { name: "read #general --json --format text: --json wins", args: ["read", "#general", "--json", "--format", "text"], fixtures: WORLD, check: has("stdout", '"ts"') },
  { name: "read #general --json --json", args: ["read", "#general", "--json", "--json"], fixtures: WORLD },
  { name: "read #general --no-json", args: ["read", "#general", "--no-json"], fixtures: WORLD },
  { name: "read --json: numbers, key order and escapes as JSON.stringify writes them", args: ["read", "C00000001", "--json"], fixtures: { "conversations.history": { __raw: RAW_HISTORY } }, check: has("stdout", '"reply_count":12345678901234567000') },
  { name: "read: the same raw history as text", args: ["read", "C00000001"], fixtures: { ...USERS, ...AUTH, "conversations.history": { __raw: RAW_HISTORY } } },
  { name: "read @alice: the DM", args: ["read", "@alice"], fixtures: WORLD, check: histParams("D00000001") },
  { name: "read @me", args: ["read", "@me", "--json"], fixtures: WORLD, check: histParams("D00000009") },
  { name: "read U00000001: a bare user id is the DM", args: ["read", "U00000001"], fixtures: WORLD, check: histParams("D00000001") },
  { name: "read <permalink>: the channel's history", args: ["read", PERMALINK], fixtures: WORLD, check: histParams("C00000002") },
  {
    name: "read <permalink?thread_ts>: the thread", args: ["read", THREAD_LINK, "-n", "7"], fixtures: WORLD,
    check: all(requested("conversations.history", 0), (o) => expect(paramsOf("conversations.replies")(o)).toEqual([{ channel: "C00000002", ts: "1699999999.000001", limit: "7" }])),
  },
  { name: "read <permalink?thread_ts> --json", args: ["read", THREAD_LINK, "--json"], fixtures: WORLD },
  { name: "read <permalink with an empty thread_ts>: the history", args: ["read", `${PERMALINK}?thread_ts=&cid=C00000002`], fixtures: WORLD, check: histParams("C00000002") },
  { name: "read #nope", args: ["read", "#nope"], fixtures: WORLD, check: all(exits(1), has("stderr", "channel not found: #nope")) },
  { name: "read general: a bare name is not a target", args: ["read", "general"], fixtures: WORLD, check: has("stderr", "Target must start with # or @") },
  { name: "read @nobody", args: ["read", "@nobody"], fixtures: WORLD, check: exits(1) },
  { name: "read: an empty history", args: ["read", "C00000001"], fixtures: { "conversations.history": { ok: true, messages: [] } }, check: (o) => expect(o.stdout).toBe("") },
  { name: "read: a history without messages", args: ["read", "C00000001", "--json"], fixtures: { "conversations.history": { ok: true } } },
  { name: "read: messages that are not objects", args: ["read", "C00000001"], fixtures: { "conversations.history": { ok: true, messages: [null, 3, [], "x", {}] } } },
  { name: "read --json: messages that are not objects", args: ["read", "C00000001", "--json"], fixtures: { "conversations.history": { ok: true, messages: [null, 3, [], "x", {}] } } },
  {
    name: "read --json: odd field types", args: ["read", "C00000001", "--json"],
    fixtures: { "conversations.history": { ok: true, messages: [
      { ts: null, user: 5, text: 7, reactions: "x", files: [], attachments: [] },
      { reactions: [], files: "x", reply_count: null, latest_reply: undefined, reply_users_count: [1, { a: 2 }] },
      { reactions: [null, { name: 1, count: "2", users: null }], files: [null, { name: "", title: "t", url_private_download: 0, url_private: "u" }], attachments: [null, { is_msg_unfurl: true }, { message_blocks: "x", original_url: "o" }] },
    ] } },
  },
  { name: "read: Slack's error", args: ["read", "C00000001"], fixtures: { "conversations.history": { ok: false, error: "not_in_channel" } }, check: all(exits(1), has("stderr", "Slack error on conversations.history?channel=C00000001&limit=20: not_in_channel")) },
  { name: "read: a history that is not JSON", args: ["read", "C00000001"], fixtures: { "conversations.history": NOT_JSON }, check: has("stderr", "is not JSON") },
  { name: "read: nothing listening", args: ["read", "C00000001"], env: { SLACK_API_BASE: "http://127.0.0.1:1/api" }, check: has("stderr", "no answer from http://127.0.0.1:1") },
  { name: "read: rate limited, then answered", args: ["read", "C00000001"], fixtures: { ...WORLD, "conversations.history": { __sequence: [{ __status: 429, __retryAfter: 0, ok: false }, { ok: true, messages: HISTORY.slice(0, 3) }] } }, check: has("stderr", "— waiting") },
  { name: "read: rate limited past the budget", args: ["read", "C00000001"], env: { SLACK_RATELIMIT_WAIT_SEC: "0" }, fixtures: { "conversations.history": { __status: 429, __retryAfter: 3, ok: false } }, check: has("stderr", "retry after 3s") },
  { name: "read: an author's users.info is not JSON", args: ["read", "C00000001", "-n", "3"], fixtures: { ...WORLD, "users.info__user=U00000001": NOT_JSON } },
  { name: "read: the lookup cache", args: ["read", "C00000001"], fixtures: WORLD, files: { ".config/slack-cli/cache.json": JSON.stringify({ channels: {}, users: { "T00000001\tU00000001": { value: "alice-cached", expires: 99999999999999 } } }) } },
  { name: "read: no token", args: ["read", "#general"], env: { SLACK_TOKEN: null }, check: all(exits(1), has("stderr", "No Slack token found")) },
  { name: "read -w: a desktop profile sends its cookie", args: ["read", "#general", "-w", "acme-alice"], env: { SLACK_TOKEN: null }, files: PROFILES_FILE, fixtures: WORLD, check: (o) => expect(o.requests.every((r) => r.cookie === "d=xoxd-shared")).toBe(true) },
  { name: "read: xoxc- with SLACK_COOKIE", args: ["read", "C00000001", "-n", "3"], env: { SLACK_TOKEN: "xoxc-session", SLACK_COOKIE: "xoxd-env" }, fixtures: WORLD },
  { name: "read --as-user", args: ["read", "C00000001", "--as-user", "-n", "2"], fixtures: WORLD },

  // --unreplied: auth.test, then one conversations.replies per thread parent.
  {
    name: "read --unreplied: what awaits your answer", args: ["read", "#general", "--unreplied"], fixtures: UNREPLIED,
    check: all(exits(0), has("stdout", "mine, they answered"), (o) => expect(o.stdout).not.toContain("theirs, I answered"), requested("conversations.replies", 3)),
  },
  { name: "read --unreplied --json", args: ["read", "#general", "--unreplied", "--json"], fixtures: UNREPLIED },
  { name: "read --unreplied: auth.test without a user_id", args: ["read", "#general", "--unreplied"], fixtures: { ...UNREPLIED, "auth.test": { ok: true, team_id: "T00000001" } } },
  { name: "read --unreplied: a user_id that is a number", args: ["read", "C00000001", "--unreplied", "--json"], fixtures: { ...UNREPLIED, "auth.test": { ok: true, user_id: 9 }, "conversations.history": { ok: true, messages: [{ user: 9, ts: "1.0", text: "a number" }, { user: "9", ts: "2.0", text: "a string" }] } } },
  { name: "read --unreplied: auth.test fails", args: ["read", "C00000001", "--unreplied"], fixtures: { ...UNREPLIED, "auth.test": { ok: false, error: "invalid_auth" } }, check: all(exits(1), has("stderr", "Slack error on auth.test?: invalid_auth")) },
  { name: "read --unreplied: a thread's replies fail", args: ["read", "C00000001", "--unreplied"], fixtures: { ...UNREPLIED, [repl("C00000001", "1700000003.000100", "200")]: { ok: false, error: "thread_not_found" } }, check: has("stderr", "Slack error on conversations.replies?channel=C00000001&ts=1700000003.000100&limit=200: thread_not_found") },
  { name: "read <permalink?thread_ts> --unreplied", args: ["read", THREAD_LINK, "--unreplied"], fixtures: WORLD },
];

// ─────────────────────────────── read <alias> ───────────────────────────────

const SUBS = `subscriptions:
  standup: { channel: C00000001, thread_ts: "1700000000.000100", added: "2026-01-01T00:00:00.000Z" }
  general: { channel: "#general", note: a channel }
  unquoted: { channel: C00000002, thread_ts: 1700000000.000100 }
  dm: { channel: "@alice" }
`;
const SCOPE = { "work/.slack-hub/settings.yml": SUBS };
const ALIAS: Case[] = [
  {
    name: "read <alias of a thread>: --limit at least 100", args: ["read", "standup"], files: SCOPE, fixtures: WORLD,
    check: all(exits(0), (o) => expect(paramsOf("conversations.replies")(o)).toEqual([{ channel: "C00000001", ts: "1700000000.000100", limit: "100" }])),
  },
  { name: "read <alias of a thread> -n 5", args: ["read", "standup", "-n", "5"], files: SCOPE, fixtures: WORLD, check: (o) => expect(paramsOf("conversations.replies")(o)[0]?.limit).toBe("100") },
  { name: "read <alias of a thread> -n 150", args: ["read", "standup", "-n", "150"], files: SCOPE, fixtures: WORLD, check: (o) => expect(paramsOf("conversations.replies")(o)[0]?.limit).toBe("150") },
  { name: "read <alias of a thread> -n 100.5", args: ["read", "standup", "-n", "100.5"], files: SCOPE, fixtures: WORLD },
  { name: "read <alias of a thread> --json", args: ["read", "standup", "--json"], files: SCOPE, fixtures: WORLD },
  { name: "read <alias of a thread> --unreplied: not applied", args: ["read", "standup", "--unreplied"], files: SCOPE, fixtures: WORLD, check: requested("auth.test", 1) },
  { name: "read <alias of a channel>", args: ["read", "general"], files: SCOPE, fixtures: WORLD, check: histParams("C00000001") },
  { name: "read <alias of a channel> -n 3 --unreplied --json", args: ["read", "general", "-n", "3", "--unreplied", "--json"], files: SCOPE, fixtures: UNREPLIED },
  { name: "read <alias with an unquoted thread_ts>: a channel alias", args: ["read", "unquoted"], files: SCOPE, fixtures: WORLD, check: histParams("C00000002") },
  { name: "read <alias of a DM>", args: ["read", "dm", "-n", "2"], files: SCOPE, fixtures: WORLD, check: histParams("D00000001", "2") },
  { name: "read <not an alias here>", args: ["read", "nope"], files: SCOPE, fixtures: WORLD, check: has("stderr", "Target must start with # or @") },
  { name: "read <a name aliases cannot have>", args: ["read", "Standup"], files: SCOPE, fixtures: WORLD, check: has("stderr", "got: Standup") },
  { name: "read #general with an alias named general: not an alias", args: ["read", "#general"], files: SCOPE, fixtures: WORLD, check: histParams("C00000001") },
  { name: "read <alias from the global scope>", args: ["read", "standup"], files: { ".config/slack-hub/settings.yml": SUBS }, fixtures: WORLD, check: requested("conversations.replies", 1) },
  { name: "read <alias from SLACK_HUB_HOME>", args: ["read", "general"], env: { SLACK_HUB_HOME: "{home}/hub" }, files: { "hub/settings.yml": SUBS }, fixtures: WORLD, check: histParams("C00000001") },
  { name: "read <alias>: the nearest scope wins over the global one", args: ["read", "standup"], files: { ...SCOPE, ".config/slack-hub/settings.yml": "subscriptions:\n  standup: { channel: C00000009 }\n" }, fixtures: WORLD, check: requested("conversations.replies", 1) },
  { name: "read <alias>: the global one when the nearest has none", args: ["read", "other"], files: { ...SCOPE, ".config/slack-hub/settings.yml": "subscriptions:\n  other: { channel: C00000002 }\n" }, fixtures: WORLD, check: histParams("C00000002") },
  { name: "read <alias>: settings.local.yml over settings.yml", args: ["read", "standup"], files: { ...SCOPE, "work/.slack-hub/settings.local.yml": "subscriptions:\n  standup: { channel: C00000002 }\n" }, fixtures: WORLD, check: histParams("C00000002") },
  {
    name: "read <alias>: restrict_to_subscriptions ignores settings.local.yml", args: ["read", "standup"],
    files: { "work/.slack-hub/settings.yml": `restrict_to_subscriptions: true\n${SUBS}`, "work/.slack-hub/settings.local.yml": "subscriptions:\n  standup: { channel: C00000002 }\n" }, fixtures: WORLD,
    check: requested("conversations.replies", 1),
  },
  { name: "read <alias> in the legacy .slack-term/", args: ["read", "general"], files: { "work/.slack-term/settings.yml": SUBS }, fixtures: WORLD, check: histParams("C00000001") },
  { name: "read <alias> from a parent directory's scope", args: ["read", "general"], files: { ".slack-hub/settings.yml": SUBS }, fixtures: WORLD, check: histParams("C00000001") },
  { name: "read <alias>: a settings.local.yml that is a directory", args: ["read", "general"], files: { "work/.slack-hub/settings.yml": SUBS, "work/.slack-hub/settings.local.yml/": "" }, fixtures: WORLD, check: exits(1) },
];

// ─────────────────────────────── read (no target) ───────────────────────────────

const OVERVIEW_CHANNELS = [
  { id: "C00000001", name: "general", is_member: true, updated: 1700000900000 },
  { id: "C00000002", name: "random", is_member: true, updated: "1700000800000" },
  { id: "D00000001", is_im: true, user: "U00000001", is_member: true, updated: 1700000700000 },
  { id: "G00000002", is_mpim: true, is_member: true, updated: 1700000600000 },
  { id: "C00000004", name: "not-joined", is_member: false, updated: 1800000000000 },
  { id: "C00000005", name: "quiet", is_member: true, updated: 1700000500000 },
  { id: "C00000006", name: "sixth", is_member: true, updated: 1700000450000 },
  { id: 7, name: 8, user: 9, is_member: true, updated: 1700000400000 },
  { id: "C00000008", name: "eighth", is_member: true, updated: 5 },
  { id: "C00000009", name: "ninth", is_member: true },
  // null ?? 0 is 0 too: after #ninth, as the sort is stable.
  { id: "C0000000A", name: "tenth", is_member: true, updated: null },
  { id: "C0000000B", name: "left-out", is_member: true, updated: -1 },
  null, "x",
];
const RECENT = [
  { user: "U00000001", ts: "1700000009.000100", text: "newest <@U00000002> first line\nsecond line" },
  { user: "U00000002", ts: "1700000008.000100", text: "<@U00000001> starts with a mention" },
  { subtype: "channel_join", user: "U00000003", ts: "1700000007.000100", text: "joined" },
  { username: "deploy-bot", bot_id: "B00000001", ts: "1700000006.000100", text: "bot says <@U00000003|carol> <!date^1700000000^{date}|x>" },
  { ts: "1700000005.000100", text: "" },
  { subtype: null, ts: "1700000004.000100", text: "no user at all" },
  { user: "U00000005", ts: "1700000003.000100", text: "an unknown user" },
];
const recent = (id: string, messages: unknown[]) => ({ [hist(id, "5")]: { ok: true, messages } });
const OVERVIEW: InlineFixtures = {
  ...USERS, ...AUTH,
  [ALL_TYPES]: page("channels", OVERVIEW_CHANNELS),
  ...recent("C00000001", RECENT),
  ...recent("C00000002", RECENT.slice(3)),
  ...recent("D00000001", [{ user: "U00000001", ts: "1.0", text: "in the DM" }, "not an object", { user: "U00000007", ts: "0.5", text: "real_name null" }]),
  ...recent("G00000002", [{ user: "U00000004", ts: "1.0", text: "dave has no display name" }]),
  ...recent("C00000005", [{ subtype: "bot_message", text: "nothing to show" }, { text: "<@U00000001>" }]),
  ...recent("7", [{ user: "U00000003", ts: "1.0", text: "a channel id that is a number <@U00000001>" }]),
  ...recent("C00000006", [{ user: "U00000002", ts: "1.0", text: "sixth" }]),
  ...recent("C00000008", [{ user: 42, username: "named", ts: "1.0", text: "a user that is not a string" }]),
  ...recent("C00000009", [{ user: "U00000002", text: "ninth" }]),
  ...recent("C0000000A", [{ user: "U00000002", text: "tenth" }]),
  ...recent("C0000000B", [{ user: "U00000002", text: "never read" }]),
};
const OVERVIEW_CASES: Case[] = [
  {
    name: "read: the overview of your ten newest conversations", args: ["read"], fixtures: OVERVIEW,
    check: all(exits(0), has("stdout", "-- #general --------------------------------\n  bot: no user at all\n"), has("stdout", "  Alice: newest @Bob Example first line\n"), requested("conversations.history", 10), (o) => expect(o.stdout).not.toContain("never read")),
  },
  { name: "msgs", args: ["msgs"], fixtures: OVERVIEW },
  { name: "read \"\": no target", args: ["read", ""], fixtures: OVERVIEW, check: requested("conversations.history", 10) },
  { name: "read --json -n 3 --unreplied: options it does not take", args: ["read", "--json", "-n", "3", "--unreplied"], fixtures: OVERVIEW, check: has("stdout", "-- #general") },
  { name: "read --format jsonl", args: ["read", "--format", "jsonl"], fixtures: OVERVIEW },
  { name: "read: the list on two pages", args: ["read"], fixtures: { ...OVERVIEW, [ALL_TYPES]: page("channels", OVERVIEW_CHANNELS.slice(0, 2), "p2"), [ALL_TYPES.replace("__", "__cursor=p2&")]: page("channels", OVERVIEW_CHANNELS.slice(2)) }, check: requested("conversations.list", 2) },
  { name: "read: no conversations", args: ["read"], fixtures: { [ALL_TYPES]: page("channels", []) }, check: (o) => expect(o.stdout).toBe("") },
  { name: "read: conversations.list fails", args: ["read"], fixtures: { [ALL_TYPES]: { ok: false, error: "invalid_auth" } }, check: all(exits(1), has("stderr", "Slack error on conversations.list?limit=200&types=public_channel%2Cprivate_channel%2Cim%2Cmpim: invalid_auth")) },
  { name: "read: a history fails after some output", args: ["read"], fixtures: { ...OVERVIEW, [hist("D00000001", "5")]: { ok: false, error: "missing_scope" } }, check: all(exits(1), has("stdout", "-- #random"), has("stderr", "Slack error on conversations.history?channel=D00000001&limit=5: missing_scope")) },
  { name: "read: a history that is not JSON", args: ["read"], fixtures: { ...OVERVIEW, [hist("C00000002", "5")]: NOT_JSON }, check: exits(1) },
  { name: "read: users.info rate limited, no wait budget", args: ["read"], env: { SLACK_RATELIMIT_WAIT_SEC: "0" }, fixtures: { ...OVERVIEW, "users.info__user=U00000001": { __status: 429, __retryAfter: 1, ok: false } } },
  { name: "read -w: no cookie is passed", args: ["read", "-w", "acme-alice"], env: { SLACK_TOKEN: null }, files: PROFILES_FILE, fixtures: OVERVIEW, check: (o) => expect(o.requests[0]?.cookie).toBeNull() },
  { name: "read: xoxc- with SLACK_COOKIE", args: ["read"], env: { SLACK_TOKEN: "xoxc-session", SLACK_COOKIE: "xoxd-env" }, fixtures: OVERVIEW, check: (o) => expect(o.requests[0]?.cookie).toBe("d=xoxd-env") },
  { name: "read: a display name that is not a string", args: ["read"], fixtures: { ...OVERVIEW, "users.info__user=U00000001": user("U00000001", "alice", { profile: { display_name: { length: 2 } } }), "users.info__user=U00000002": user("U00000002", "bob", { real_name: 12 }) } },
];

// ─────────────────────────────── thread, every format ───────────────────────────────

const ROOT = "1700000000.000100";
const PARENT = { type: "message", user: "U00000001", ts: ROOT, text: "parent\twith a tab\\ and a\r\nnew line", reply_count: 3, files: [{ id: "F1" }, {}] };
const R1 = { type: "message", user: "U00000002", ts: "1700000001.000200", text: "first reply <@U00000001>", thread_ts: ROOT };
const R2 = { type: "message", bot_id: "B00000001", username: "deploy-bot", ts: "1700000002.000300", text: "second reply", thread_ts: ROOT, reactions: [{ name: "eyes", count: 1, users: ["U00000001"] }] };
const R3 = { type: "message", ts: "1700000003.000400", text: "third reply, no author", thread_ts: ROOT, files: "x" };
const THREAD_WORLD: InlineFixtures = {
  ...WORLD,
  [repl("C00000001", ROOT, "100")]: { ok: true, messages: [PARENT, R1, R2, R3] },
  [repl("C00000001", ROOT, "3")]: { ok: true, messages: [PARENT, R1, R2] },
  // Every page: the parent first on each, as Slack returns it.
  [repl("C00000001", ROOT, "200")]: { ok: true, messages: [PARENT, R1], response_metadata: { next_cursor: "page2" } },
  [repl("C00000001", ROOT, "200", "page2")]: { ok: true, messages: [PARENT, R1, R2], response_metadata: { next_cursor: "page3" } },
  [repl("C00000001", ROOT, "200", "page3")]: { ok: true, messages: [PARENT, R3], response_metadata: { next_cursor: "" } },
};
const pages = (n: number) => (o: Outcome) => expect(paramsOf("conversations.replies")(o).map((p) => p.cursor ?? "")).toEqual(["", "page2", "page3"].slice(0, n));
const T = ["thread", "C00000001", ROOT];
const THREAD_FORMATS: Case[] = [
  { name: "thread --json", args: [...T, "--json"], fixtures: THREAD_WORLD, check: all(exits(0), has("stdout", '"reactions":[{"name":"eyes","count":1,"users":["U00000001"]}]'), (o) => expect(paramsOf("conversations.replies")(o)).toEqual([{ channel: "C00000001", ts: ROOT, limit: "100" }])) },
  { name: "thread --format jsonl", args: [...T, "--format", "jsonl"], fixtures: THREAD_WORLD },
  { name: "thread --format=jsonl -n 3", args: [...T, "--format=jsonl", "-n", "3"], fixtures: THREAD_WORLD, check: (o) => expect(paramsOf("conversations.replies")(o)[0]?.limit).toBe("3") },
  { name: "thread --json --format tsv: --json wins", args: [...T, "--json", "--format", "tsv"], fixtures: THREAD_WORLD, check: requested("conversations.replies", 1) },
  { name: "thread #general --json", args: ["thread", "#general", ROOT, "--json"], fixtures: THREAD_WORLD },
  { name: "thread -n 0.5", args: [...T, "-n", "0.5"], fixtures: { ...THREAD_WORLD, [repl("C00000001", ROOT, "0.5")]: { ok: true, messages: [PARENT] } }, check: has("stdout", "parent") },
  { name: "thread -n -2", args: [...T, "-n", "-2"], fixtures: THREAD_WORLD, check: (o) => expect(paramsOf("conversations.replies")(o)[0]?.limit).toBe("-2") },
  { name: "thread --format tsv: every page, each message once", args: [...T, "--format", "tsv"], fixtures: THREAD_WORLD, check: all(exits(0), has("stdout", `${ROOT}\tU00000001\tparent\\twith a tab\\\\ and a\\r\\nnew line [files: 2]\n`), pages(3)) },
  { name: "thread --format tsv -n 3: the limit is not used", args: [...T, "--format", "tsv", "-n", "3"], fixtures: THREAD_WORLD, check: pages(3) },
  { name: "thread @alice --format tsv", args: ["thread", "@alice", ROOT, "--format", "tsv"], fixtures: { ...WORLD, "conversations.replies": { ok: true, messages: [PARENT, R1] } } },
  { name: "thread <ISO stamp> --format tsv", args: ["thread", "C00000001", "2023-11-14T22:13:20.000100", "--format", "tsv"], fixtures: THREAD_WORLD, check: pages(3) },
  { name: "thread --since 0: every page, every reply", args: [...T, "--since", "0"], fixtures: THREAD_WORLD, check: all(exits(0), has("stdout", "third reply"), pages(3)) },
  { name: "thread --since <a reply's ts>: the replies after it", args: [...T, "--since", "1700000001.000200"], fixtures: THREAD_WORLD, check: all(has("stdout", "second reply"), (o) => expect(o.stdout).not.toContain("first reply")) },
  { name: "thread --since <ISO stamp> --json", args: [...T, "--since", "2023-11-14T22:13:21.000200", "--json"], fixtures: THREAD_WORLD },
  { name: "thread --since <ts> --format tsv", args: [...T, "--since", ROOT, "--format", "tsv"], fixtures: THREAD_WORLD },
  { name: "thread --since=-5 -n 1", args: [...T, "--since=-5", "-n", "1"], fixtures: THREAD_WORLD },
  { name: "thread --since \"\": Number(\"\") is 0", args: [...T, "--since", ""], fixtures: THREAD_WORLD, check: has("stdout", "parent") },
  { name: "thread --since 0x10", args: [...T, "--since", "0x10"], fixtures: THREAD_WORLD },
  { name: "thread --since 9999999999: nothing after it", args: [...T, "--since", "9999999999"], fixtures: THREAD_WORLD, check: (o) => expect(o.stdout).toBe("") },
  { name: "thread --since abc: refused once the thread is read", args: [...T, "--since", "abc"], fixtures: THREAD_WORLD, check: all(exits(1), has("stderr", "--since needs a message ts (1700000000.000100) or ISO stamp (got abc)"), pages(3)) },
  { name: "thread --since with terminal controls in it", args: [...T, "--since", "\u001b[31mred\u001b[0m‮\u0007x"], fixtures: THREAD_WORLD, check: has("stderr", "(got redx)") },
  { name: "thread --since <a date that is not one>", args: [...T, "--since", "2026-13-01T00:00:00.000100"], fixtures: THREAD_WORLD, check: has("stderr", 'Cannot parse date in "2026-13-01T00:00:00.000100"') },
  { name: "thread --since <an ISO stamp without microseconds>", args: [...T, "--since", "2026-01-01T00:00:00Z"], fixtures: THREAD_WORLD, check: has("stderr", "Invalid message timestamp") },
  { name: "thread --since: --since Infinity", args: [...T, "--since", "Infinity"], fixtures: THREAD_WORLD, check: exits(1) },
  { name: "thread @alice --since 0", args: ["thread", "@alice", ROOT, "--since", "0"], fixtures: { ...WORLD, "conversations.replies": { ok: true, messages: [PARENT, R1] } } },
  {
    name: "thread --format tsv: odd messages, and ones without a ts counted once", args: [...T, "--format", "tsv"],
    fixtures: { [repl("C00000001", ROOT, "200")]: { ok: true, messages: [null, 3, { text: "no ts" }, { ts: 5, user: "U1", text: 9 }, { ts: "5", files: [] }, { ts: 5 }, { ts: { a: 1 } }, { ts: { a: 1 } }, { ts: [1, [2]], bot_id: 4 }] } },
  },
  { name: "thread --format tsv: a next_cursor that is a number", args: [...T, "--format", "tsv"], fixtures: { [repl("C00000001", ROOT, "200")]: { ok: true, messages: [PARENT], response_metadata: { next_cursor: 0 } }, [repl("C00000001", ROOT, "200", "0")]: { ok: true, messages: [R1], response_metadata: { next_cursor: null } } }, check: requested("conversations.replies", 2) },
  { name: "thread --format tsv: response_metadata that is not an object", args: [...T, "--format", "tsv"], fixtures: { [repl("C00000001", ROOT, "200")]: { ok: true, messages: [PARENT], response_metadata: "x" } }, check: requested("conversations.replies", 1) },
  { name: "thread --format tsv: no messages", args: [...T, "--format", "tsv"], fixtures: { [repl("C00000001", ROOT, "200")]: { ok: true } }, check: (o) => expect(o.stdout).toBe("") },
  {
    name: "thread --format tsv: more than 200 pages", args: [...T, "--format", "tsv"], fixtures: { "conversations.replies": { ok: true, messages: [PARENT], response_metadata: { next_cursor: "again" } } },
    check: all(exits(1), has("stderr", "thread has more than 200 pages: refusing to return it partially"), requested("conversations.replies", 200)),
  },
  { name: "thread --format tsv: page 2 fails", args: [...T, "--format", "tsv"], fixtures: { ...THREAD_WORLD, [repl("C00000001", ROOT, "200", "page2")]: { ok: false, error: "internal_error" } }, check: has("stderr", "Slack error on conversations.replies?channel=C00000001&ts=1700000000.000100&limit=200&cursor=page2: internal_error") },
  { name: "thread --since 0: page 3 is not JSON", args: [...T, "--since", "0"], fixtures: { ...THREAD_WORLD, [repl("C00000001", ROOT, "200", "page3")]: NOT_JSON }, check: exits(1) },
  { name: "thread --format tsv: rate limited, then answered", args: [...T, "--format", "tsv"], fixtures: { ...THREAD_WORLD, [repl("C00000001", ROOT, "200", "page2")]: { __sequence: [{ __status: 429, __retryAfter: 0, ok: false }, { ok: true, messages: [R2] }] } }, check: has("stderr", "— waiting") },
  { name: "thread --json: the raw history's numbers", args: [...T, "--json"], fixtures: { "conversations.replies": { __raw: RAW_HISTORY } } },
  { name: "thread --format tsv -w: the profile's cookie", args: [...T, "--format", "tsv", "-w", "acme-alice"], env: { SLACK_TOKEN: null }, files: PROFILES_FILE, fixtures: THREAD_WORLD, check: (o) => expect(o.requests.every((r) => r.cookie === "d=xoxd-shared")).toBe(true) },
];

// ─────────────────────────────── dump ───────────────────────────────
// The cutoff is now − days, so the fixtures are made once, relative to the
// time this file loads; each run cuts against its own clock (seconds apart),
// and no message is near the cutoff.

const NOW = Math.floor(Date.now() / 1000);
const HOUR = 3600;
const DAY = 86_400;
const ago = (sec: number, frac = "000100"): string => `${NOW - sec}.${frac}`;
const DUMP_CHANNELS = [
  { id: "C00000001", name: "General", is_member: true, updated: 30 },
  { id: "C00000002", name: "random", is_member: true, updated: "20" },
  { id: "C00000003", name: "gen-ops", is_member: true, updated: 50 },
  { id: "C00000004", name: "not-joined-gen", is_member: false, updated: 90 },
  { id: "D00000001", is_im: true, user: "U00000001", is_member: true, updated: 80 },
  { id: "G00000001", name: "mpdm-gen--b-1", is_mpim: true, is_member: true, updated: 70 },
  { id: "C00000005", is_member: true, updated: 10 },
  { id: "C00000006", name: "old-news", is_member: true, updated: 40 },
  { id: "C00000007", name: "fails", is_member: true },
  null, 5,
];
const dumpHistory = (limit: string): InlineFixtures => ({
  [hist("C00000001", limit)]: { ok: true, messages: [
    { user: "U00000001", ts: ago(HOUR), text: "an hour ago <@U00000002>\nsecond line <!date^1700000000^{date}|x>\n\nafter a blank" },
    { username: "deploy-bot", bot_id: "B00000001", ts: ago(2 * HOUR), text: "a bot <@U00000003|carol>" },
    { subtype: "channel_join", user: "U00000003", ts: ago(3 * HOUR), text: "joined" },
    { subtype: null, ts: ago(2 * DAY + 5 * HOUR), text: "two days ago, no author" },
    { user: "U00000005", ts: ago(3 * DAY + HOUR), text: 42 },
    { user: "U00000002", ts: ago(8 * DAY + HOUR), text: "eight days ago" },
    { user: "U00000003", ts: ago(30 * DAY), text: "a month ago" },
    { user: "U00000004", text: "no ts" },
  ] },
  [hist("C00000002", limit)]: { ok: true, messages: [{ user: "U00000002", ts: ago(5 * HOUR + 1), text: "random, five hours ago" }, "not an object", { user: "U00000001", ts: NOW - 12 * HOUR, text: "a ts that is a number" }] },
  [hist("C00000003", limit)]: { ok: true, messages: [{ user: "U00000004", ts: ago(4 * DAY), text: "gen-ops, four days ago" }, { user: "U00000007", ts: ago(6 * DAY + HOUR), text: "six days ago" }] },
  [hist("C00000005", limit)]: { ok: true, messages: [{ user: "U00000001", ts: ago(10 * HOUR), text: "a channel without a name" }] },
  [hist("C00000006", limit)]: { ok: true, messages: [{ user: "U00000001", ts: ago(20 * DAY), text: "too old" }] },
  [hist("C00000007", limit)]: { ok: false, error: "not_in_channel" },
});
const DUMP: InlineFixtures = { ...USERS, ...AUTH, [ALL_TYPES]: page("channels", DUMP_CHANNELS), ...dumpHistory("200") };
// #gen-ops is read first and skipped; #General is rate limited once.
const DUMP_WAIT: InlineFixtures = {
  ...DUMP,
  [hist("C00000003", "200")]: { ok: false, error: "not_in_channel" },
  [hist("C00000001", "200")]: { __sequence: [{ __status: 429, __retryAfter: 0, ok: false }, DUMP[hist("C00000001", "200")]] },
};
const DUMP_CASES: Case[] = [
  {
    name: "dump: a week of every channel you are in, newest first", args: ["dump"], fixtures: DUMP,
    check: all(exits(0), has("stdout", "## #gen-ops (2 msgs)\n\n["), has("stdout", " ↵ "), has("stderr", "  SKIP #fails: Slack error on conversations.history?channel=C00000007&limit=200: not_in_channel\n"), has("stderr", "Dumped 9 messages across 4 channels (cutoff: 7d)")),
  },
  { name: "dump -d 1", args: ["dump", "-d", "1"], fixtures: DUMP, check: has("stderr", "(cutoff: 1d)") },
  { name: "dump --days 30", args: ["dump", "--days", "30"], fixtures: DUMP },
  { name: "dump --days 0.25", args: ["dump", "--days", "0.25"], fixtures: DUMP, check: has("stderr", "(cutoff: 0.25d)") },
  { name: "dump -d 0: nothing is new enough", args: ["dump", "-d", "0"], fixtures: DUMP, check: has("stderr", "Dumped 0 messages across 0 channels") },
  { name: "dump -d -1", args: ["dump", "-d", "-1"], fixtures: DUMP },
  { name: "dump -l 5: the limit of every history", args: ["dump", "-l", "5"], fixtures: { ...DUMP, ...dumpHistory("5") }, check: (o) => expect(paramsOf("conversations.history")(o).every((p) => p.limit === "5")).toBe(true) },
  { name: "dump --limit=1e3", args: ["dump", "--limit=1e3"], fixtures: { ...DUMP, ...dumpHistory("1000") } },
  { name: "dump -f gen: names that hold it, any case", args: ["dump", "-f", "gen"], fixtures: DUMP, check: all(has("stdout", "#General"), has("stdout", "#gen-ops"), (o) => expect(o.stdout).not.toContain("#random")) },
  { name: "dump --filter GEN", args: ["dump", "--filter", "GEN"], fixtures: DUMP },
  { name: "dump -f nomatch", args: ["dump", "-f", "nomatch"], fixtures: DUMP, check: requested("conversations.history", 0) },
  { name: "dump -f \"\": no filter", args: ["dump", "-f", ""], fixtures: DUMP },
  { name: "dump -f with a capital sigma among the names", args: ["dump", "-f", "ops"], fixtures: { ...DUMP, [ALL_TYPES]: page("channels", [...DUMP_CHANNELS, { id: "C00000009", name: "ΣΤΑΘΗΣ-ops", is_member: true, updated: 1 }]) } },
  { name: "dump: no channels", args: ["dump"], fixtures: { [ALL_TYPES]: page("channels", []) }, check: (o) => expect(o.stderr).toBe("Dumped 0 messages across 0 channels (cutoff: 7d)\n") },
  { name: "dump: conversations.list fails", args: ["dump"], fixtures: { [ALL_TYPES]: { ok: false, error: "invalid_auth" } }, check: all(exits(1), has("stderr", "invalid_auth")) },
  { name: "dump: a history that is not JSON is skipped", args: ["dump"], fixtures: { ...DUMP, [hist("C00000002", "200")]: NOT_JSON }, check: has("stderr", "  SKIP #random: Slack error on conversations.history?channel=C00000002&limit=200: the answer (HTTP 200) is not JSON") },
  { name: "dump: a history rate limited past the budget is skipped", args: ["dump"], env: { SLACK_RATELIMIT_WAIT_SEC: "0" }, fixtures: { ...DUMP, [hist("C00000003", "200")]: { __status: 429, __retryAfter: 2, ok: false } }, check: has("stderr", "  SKIP #gen-ops: Slack rate limited on conversations.history?channel=C00000003&limit=200 — retry after 2s") },
  {
    name: "dump: a channel skipped, then a rate-limit wait: stderr in the order said", args: ["dump"], fixtures: DUMP_WAIT,
    check: all(exits(0), (o) => expect(o.stderr.indexOf("  SKIP #gen-ops")).toBeLessThan(o.stderr.indexOf("— waiting")), (o) => expect(o.stderr.indexOf("— waiting")).toBeLessThan(o.stderr.indexOf("  SKIP #fails"))),
  },
  { name: "dump: nothing listening", args: ["dump"], env: { SLACK_API_BASE: "http://127.0.0.1:1/api" }, check: exits(1) },
  { name: "dump: users.info fails, the id is shown", args: ["dump", "-d", "1"], fixtures: { ...DUMP, "users.info__user=U00000001": NOT_JSON } },
  { name: "dump: TZ=UTC", args: ["dump"], env: { TZ: "UTC" }, fixtures: DUMP },
  { name: "dump: TZ=America/New_York", args: ["dump"], env: { TZ: "America/New_York" }, fixtures: DUMP },
  { name: "dump: TZ=Asia/Kolkata", args: ["dump"], env: { TZ: "Asia/Kolkata" }, fixtures: DUMP },
  { name: "dump: TZ unset (the system's zone)", args: ["dump"], env: { TZ: null }, fixtures: DUMP },
  { name: "dump: TZ in POSIX form, America/New_York to bun's own ICU (UTC to Apple's, which knows no EST5EDT)", args: ["dump"], env: { TZ: "EST5EDT" }, fixtures: DUMP },
  { name: "dump: TZ naming no zone is UTC", args: ["dump"], env: { TZ: "Foo/Bar" }, fixtures: DUMP },
  { name: "dump: a message from before 1970", args: ["dump", "-d", "30000"], fixtures: { ...DUMP, [hist("C00000002", "200")]: { ok: true, messages: [{ ts: "-86400.000000", text: "old" }] } } },
  { name: "dump: TZ with a leading colon", args: ["dump"], env: { TZ: ":America/New_York" }, fixtures: DUMP },
  { name: "dump: TZ from a dotenv file is never set", args: ["dump"], env: { TZ: null }, files: { ".config/slack-cli/.env": "TZ=UTC\n" }, fixtures: DUMP },
  { name: "dump -w: no cookie is passed", args: ["dump", "-w", "acme-alice", "-d", "1"], env: { SLACK_TOKEN: null }, files: PROFILES_FILE, fixtures: DUMP, check: (o) => expect(o.requests[0]?.cookie).toBeNull() },
  { name: "dump: xoxc- with SLACK_COOKIE", args: ["dump", "-d", "1"], env: { SLACK_TOKEN: "xoxc-session", SLACK_COOKIE: "xoxd-env" }, fixtures: DUMP },
  { name: "dump: no token", args: ["dump"], env: { SLACK_TOKEN: null }, check: all(exits(1), has("stderr", "No Slack token found"), noRequests) },
];

// ─────────────────────────────── @who ───────────────────────────────
// main()'s steps before the handler are rs/src/middleware.rs's: these only
// show that the commands go through them, an alias read from the same
// settings.yml as the identities.

const ID_SETTINGS = `identities:\n  carol: { kind: user, env: CAROL_TOKEN }\n  deploy-bot: { kind: bot, env_file: ~/bot.env }\n${SUBS}`;
const ID_FILES = { ".config/slack-hub/settings.yml": ID_SETTINGS, "bot.env": "SLACK_BOT_TOKEN=xoxb-deploy\n" };
const authAll = (a: string) => (o: Outcome) => expect(o.requests.every((r) => r.auth === `Bearer ${a}`)).toBe(true);
const WHO: Case[] = [
  { name: "@who: @carol read <alias>", args: ["@carol", "read", "standup"], env: { CAROL_TOKEN: "xoxp-carol" }, files: ID_FILES, fixtures: WORLD, check: all(exits(0), authAll("xoxp-carol"), requested("conversations.replies", 1)) },
  { name: "@who: @deploy-bot read", args: ["@deploy-bot", "read"], files: ID_FILES, fixtures: OVERVIEW, check: all(exits(0), authAll("xoxb-deploy")) },
  { name: "@who: @deploy-bot thread --json", args: ["@deploy-bot", ...T, "--json"], files: ID_FILES, fixtures: THREAD_WORLD, check: authAll("xoxb-deploy") },
  { name: "@who: @carol dump -d 1", args: ["@carol", "dump", "-d", "1"], env: { CAROL_TOKEN: "xoxp-carol" }, files: ID_FILES, fixtures: DUMP, check: authAll("xoxp-carol") },
  { name: "@who: an unknown identity, before anything else", args: ["@nobody", "msgs"], files: ID_FILES, check: all(exits(2), noRequests) },
];

// ─────────────────────────────── hand-back ───────────────────────────────

// Values given twice: the TypeScript carries on with the array yargs makes.
// A limit is written as `String()` writes it ("1,2"), a format array is no
// format it knows (text), a filter or --since array fails at the first
// string method called on it, in JavaScriptCore's words.
const TWICE: Case[] = [
  { name: "twice: read #general -n 1 -n 2", args: ["read", "#general", "-n", "1", "-n", "2"], fixtures: WORLD, check: histParams("C00000001", "1,2") },
  { name: "twice: read #general --format text --format jsonl", args: ["read", "#general", "--format", "text", "--format", "jsonl"], fixtures: WORLD },
  { name: "twice: read <thread alias> -n 1 -n 2", args: ["read", "standup", "-n", "1", "-n", "2"], files: SCOPE, fixtures: WORLD },
  { name: "twice: thread --since 1 --since 2", args: [...T, "--since", "1", "--since", "2"], fixtures: THREAD_WORLD, check: exits(1) },
  { name: "twice: thread --since <ISO> --since x", args: [...T, "--since", "2026-05-11T06:01:04.000100", "--since", "x"], fixtures: THREAD_WORLD, check: exits(1) },
  { name: "twice: thread --format jsonl --format tsv", args: [...T, "--format", "jsonl", "--format", "tsv"], fixtures: THREAD_WORLD },
  { name: "twice: thread -n 1 -n 2", args: [...T, "-n", "1", "-n", "2"], fixtures: { ...THREAD_WORLD, [repl("C00000001", ROOT, "1,2")]: { ok: true, messages: [PARENT, R1] } } },
  { name: "twice: dump -d 1 -d 2", args: ["dump", "-d", "1", "-d", "2"], fixtures: DUMP, check: has("stderr", "(cutoff: 1,2d)") },
  { name: "twice: dump -f a -f b", args: ["dump", "-f", "a", "-f", "b"], fixtures: DUMP, check: exits(1) },
  { name: "twice: dump -f a -f b, no channel to filter", args: ["dump", "-f", "a", "-f", "b"], fixtures: { [ALL_TYPES]: page("channels", [{ id: "D00000001", is_im: true, is_member: true }]) }, check: exits(0) },
  { name: "twice: dump -l 1 --limit 2", args: ["dump", "-l", "1", "--limit", "2"], fixtures: { ...DUMP, ...dumpHistory("1,2") } },
];

// Shapes the TypeScript's runtime settles: an `updated` that is not a number
// makes the comparator say NaN, and the order is JavaScriptCore's sort's
// (seven conversations or fewer, which this binary sorts as JSC does); a
// message from before 1970 is still a local date.
const ODD_UPDATED = [
  { id: "C00000001", name: "a", is_member: true, updated: 1 },
  { id: "C00000002", name: "b", is_member: true, updated: "soon" },
  { id: "C00000003", name: "c", is_member: true, updated: 3 },
  { id: "C00000004", name: "d", is_member: true, updated: 2 },
  { id: "C00000005", name: "e", is_member: true, updated: 5 },
  { id: "C00000006", name: "f", is_member: true },
  { id: "C00000007", name: "g", is_member: true, updated: 4 },
];
const SHAPES: Case[] = [
  {
    name: "read, an `updated` that is not a number", args: ["read"],
    fixtures: { ...USERS, [ALL_TYPES]: page("channels", ODD_UPDATED), ...Object.assign({}, ...ODD_UPDATED.map((c) => recent(c.id, [{ user: "U00000001", ts: "1.0", text: `in ${c.name}` }]))) },
  },
  {
    name: "dump, an `updated` that is not a number", args: ["dump"],
    fixtures: { ...USERS, [ALL_TYPES]: page("channels", ODD_UPDATED), ...Object.assign({}, ...ODD_UPDATED.map((c) => ({ [hist(c.id, "200")]: { ok: true, messages: [{ user: "U00000001", ts: ago(HOUR), text: `in ${c.name}` }] } }))) },
  },
  { name: "dump, a message from before 1970", args: ["dump", "-d", "30000"], fixtures: { ...DUMP, [hist("C00000002", "200")]: { ok: true, messages: [{ ts: "-86400.000000", text: "old" }] } } },
  { name: "dump, a message from 1965 in New York", args: ["dump", "-d", "30000"], env: { TZ: "America/New_York" }, fixtures: { ...DUMP, [hist("C00000002", "200")]: { ok: true, messages: [{ ts: "-157766400.000000", text: "old" }] } } },
];

const HANDED_BACK: Route[] = [
  { name: "hand-back: read, SLACK_HUB_NO_NATIVE=1", args: ["read", "#general"], env: { SLACK_HUB_NO_NATIVE: "1" } },
  { name: "hand-back: dump, SLACK_HUB_NO_NATIVE=1", args: ["dump"], env: { SLACK_HUB_NO_NATIVE: "1" } },
  { name: "hand-back: thread --json, SLACK_HUB_NO_NATIVE=1", args: [...T, "--json"], env: { SLACK_HUB_NO_NATIVE: "1" } },
];

// What JavaScript itself decides: a capital sigma's lower case, the RegExp a
// mention id makes, JSON with a lone surrogate (printed as text: U+FFFD).
const RUNTIME: Case[] = [
  { name: "runtime: dump -f with a capital sigma", args: ["dump", "-f", "Σ"] },
  { name: "runtime: read, a mention id a RegExp cannot hold", args: ["read", "C00000001"], fixtures: { "conversations.history": { ok: true, messages: [{ text: "<@U1234567(8>" }] } } },
  { name: "runtime: read (overview), a mention id a RegExp cannot hold", args: ["read"], fixtures: { ...OVERVIEW, [hist("C00000001", "5")]: { ok: true, messages: [{ user: "U00000001", text: "hi <@U1234567.8>" }] } } },
  { name: "runtime: dump, a mention id a RegExp cannot hold", args: ["dump"], fixtures: { ...DUMP, [hist("C00000002", "200")]: { ok: true, messages: [{ ts: ago(HOUR), text: "<@U1234567+8>" }] } } },
  { name: "runtime: read, a lone surrogate", args: ["read", "C00000001", "--json"], fixtures: { "conversations.history": { __raw: String.raw`{"ok":true,"messages":[{"text":"\ud800"}]}` } } },
  { name: "runtime: thread --format tsv, a lone surrogate on page 2", args: [...T, "--format", "tsv"], fixtures: { ...THREAD_WORLD, [repl("C00000001", ROOT, "200", "page2")]: { __raw: String.raw`{"ok":true,"messages":[{"ts":"\ud800"}]}` } } },
];

// ─────────────────────────────── terminals, installs ───────────────────────────────

const TERMINAL: Case[] = [
  { name: "terminal: read #general", args: ["read", "#general", "-n", "5"], fixtures: WORLD, check: has("stdout", "@alice") },
  // A skipped channel's line comes between the others, as dump prints them.
  { name: "terminal: dump, a channel skipped in the middle", args: ["dump"], fixtures: { ...DUMP, [hist("C00000002", "200")]: { ok: false, error: "not_in_channel" } }, check: has("stdout", "\x1b[31m  SKIP #random") },
  { name: "terminal: dump, a rate-limit wait between the channels", args: ["dump"], fixtures: DUMP_WAIT, check: has("stdout", "— waiting") },
  { name: "terminal: read, an error after some output", args: ["read"], fixtures: { ...OVERVIEW, [hist("D00000001", "5")]: { ok: false, error: "missing_scope" } }, check: has("stdout", "\x1b[31mSlack error") },
];

const INSTALLED: Case[] = [
  { name: "installed: read #general is native", args: ["read", "#general"], fixtures: WORLD },
  { name: "installed: read is native", args: ["read"], fixtures: OVERVIEW },
  { name: "installed: thread --format tsv is native", args: [...T, "--format", "tsv"], fixtures: THREAD_WORLD },
  { name: "installed: dump is native", args: ["dump"], fixtures: DUMP },
];

parity("parity: read <target>", READ);
parity("parity: read <alias>", ALIAS);
parity("parity: read, the overview", OVERVIEW_CASES);
parity("parity: thread in every format", THREAD_FORMATS);
parity("parity: dump", DUMP_CASES);
parity("parity: read/thread/dump with @who", WHO);
parity("parity: read/thread/dump, what JavaScript itself decides", RUNTIME.filter((c) => c.name !== "runtime: read, a lone surrogate"));
// JSON.stringify writes a lone surrogate as the escape `\ud800`; the binary
// has read it as U+FFFD, and writes that character.
native("native: read/thread/dump, JSON serde_json alone does not read", RUNTIME.filter((c) => c.name === "runtime: read, a lone surrogate").map((c) => ({
  ...c, expect: answers({ stdout: '{"ts":null,"user":null,"username":null,"bot_id":null,"thread_ts":null,"text":"\ufffd"}\n', exit: 0 }),
})));
parity("parity: read/thread/dump, values given twice", TWICE);
parity("parity: read/thread/dump, shapes the runtime settles", SHAPES);
handedBack("parity: read/thread/dump shapes handed back", HANDED_BACK);
onATerminal("parity: read/dump on a terminal", TERMINAL);
nativeWithRoot("parity: read/thread/dump installed from npm", INSTALLED);

// bun has `"TZ" in process.env` always, so the CLI's own dotenv files never set it.
parity("parity: a TZ in the CLI's dotenv files is never set", [
  { name: "dump, TZ from a dotenv file", args: ["dump"], env: { TZ: null }, files: { ".config/slack-cli/.env": "TZ=UTC\n" } },
]);
