// Parity: `channel ls/get`, `user ls/get`, and `thread` by every target form.
//
// These are the commands that prove the shared resolvers of rs/src/resolve.rs
// and rs/src/target.rs (resolveChannel, resolveUserId, searchUsers with its
// Slack Connect DM scan, the DM helpers, permalinks, ISO stamps), the compact
// JSON writer (jsonl), POST with a JSON body (conversations.open, when you
// have no DM with yourself) and the lower case and local time zone tables
// recorded from bun. See tests/parity/runner.ts for what a case compares.
import { describe, test, expect } from "../harness.ts";
import { spawnSync } from "node:child_process";
import { join } from "node:path";
import {
  PROFILES_FILE, ROOT, all, answers, exits, handedBack, has, native, nativeWithRoot, onATerminal, parity,
  type Case, type InlineFixtures, type NativeCase, type Outcome, type Route,
} from "./runner.ts";

/** The mock's key for a GET fixture with these params (tests/mock.ts). */
const k = (method: string, params: Record<string, string> = {}): string => {
  const parts = Object.keys(params).sort().map((p) => `${p}=${params[p]}`).join("&");
  return (parts ? `${method}__${parts}` : method).replace(/[^a-zA-Z0-9_.=&-]/g, "_");
};
const ALL_TYPES = { limit: "200", types: "public_channel,private_channel,im,mpim" };
const LIST = k("conversations.list", ALL_TYPES);
const NAMED = k("conversations.list", { limit: "200", types: "public_channel,private_channel", exclude_archived: "true" });
const IMS = k("conversations.list", { types: "im", limit: "200" });
const USERS_LIST = k("users.list", { limit: "200" });
const after = (key: string, cursor: string): string => key.replace("__", `__cursor=${cursor}&`);
const info = (id: string) => k("users.info", { user: id });
const chInfo = (id: string) => k("conversations.info", { channel: id });
const page = (field: string, items: unknown[], next?: unknown) => ({ ok: true, [field]: items, ...(next === undefined ? {} : { response_metadata: { next_cursor: next } }) });
const requested = (method: string, n: number) => (o: Outcome) => expect(o.requests.filter((r) => r.method === method).length).toBe(n);

const AUTH: InlineFixtures = { "auth.test": { ok: true, team_id: "T00000001", user_id: "U00000009", user: "me", team: "Acme", url: "https://acme.slack.com/" } };

// ─────────────────────────────── channel ls ───────────────────────────────

const CHANNELS = [
  { id: "C00000001", name: "general", is_member: true, updated: 1700000000000, purpose: { value: "Company-wide\nsecond line" } },
  // The purpose is cut at 60 UTF-16 code units, here in the middle of 😀.
  { id: "C00000002", name: "random", is_member: true, updated: "1700000500000", purpose: { value: `${"x".repeat(59)}😀 tail` } },
  { id: "C00000003", name: "Ünïcode-Chan", is_member: true, updated: 1699999999999, purpose: { value: 5 } },
  { id: "G00000001", name: "secret", is_private: true, is_member: true, purpose: { value: "" } },
  { id: "C00000004", name: "not-joined", is_member: false, updated: 1800000000000, purpose: { value: "Not yet" } },
  // The same `updated` as #general: the sort keeps their order.
  { id: "D00000001", is_im: true, user: "U00000001", is_member: true, updated: 1700000000000 },
  { id: "G00000002", name: "mpdm-alice--bob-1", is_mpim: true, is_member: true, updated: 1 },
  { id: "C00000005", name: "ΣΤΑΘΗΣ-team", is_member: true, updated: 2, purpose: { value: "Greek, with a final sigma" } },
  { is_member: true, updated: 3 },
  { id: 7, name: 8, user: 9, is_member: true, updated: [4] },
  null, 5, "str",
];
const CH: InlineFixtures = { [LIST]: page("channels", CHANNELS) };
// JSON a JS object literal cannot spell: `1.0`, integers past 2^53, -0,
// integer-like keys out of JS order, escapes.
const RAW_CHANNELS = String.raw`{"ok":true,"channels":[{"b":1,"2":"two","a":1.0,"1":"one","id":"C00000001","is_member":true,"updated":12345678901234567890,"n":[-0,1e21,1E-7,0.1],"s":"q\" \\ \u0001 \u2028 ` + "\\ud83c\\udf89" + /* String.raw would respell the pair */ String.raw` \/"},{"id":"C00000002","is_member":true,"updated":1.5e3,"purpose":{"value":"ok"}}]}`;

const CHANNEL_LS: Case[] = [
  { name: "channel ls: the channels you are in, newest first", args: ["channel", "ls"], fixtures: CH, check: all(exits(0), has("stdout", "#general  C00000001  Company-wide\n"), has("stdout", "@U00000001  D00000001")) },
  { name: "channel ls --all", args: ["channel", "ls", "--all"], fixtures: CH, check: has("stdout", "(not joined)") },
  { name: "channels list -n 2", args: ["channels", "list", "-n", "2"], fixtures: CH },
  { name: "ch ls --limit=3 --all", args: ["ch", "ls", "--limit=3", "--all"], fixtures: CH },
  { name: "channel ls -n 0", args: ["channel", "ls", "-n", "0"], fixtures: CH, check: (o) => expect(o.stdout).toBe("") },
  { name: "channel ls -f GEN: the filter ignores case", args: ["channel", "ls", "-f", "GEN"], fixtures: CH, check: has("stdout", "#general") },
  { name: "channel ls --filter Ünï (lower-cased past ASCII)", args: ["channel", "ls", "--filter", "ÜNÏ"], fixtures: CH, check: has("stdout", "Ünïcode-Chan") },
  { name: "channel ls --filter=team: a capital sigma in a name that cannot match", args: ["channel", "ls", "--filter=team", "--all"], fixtures: CH, check: has("stdout", "ΣΤΑΘΗΣ-team") },
  { name: "channel ls -f nothing-matches", args: ["channel", "ls", "-f", "nothing-matches"], fixtures: CH },
  { name: "channel ls --json", args: ["channel", "ls", "--json"], fixtures: CH, check: has("stdout", '{"id":"C00000002","name":"random"') },
  { name: "channel ls --format jsonl --all", args: ["channel", "ls", "--format", "jsonl", "--all"], fixtures: CH, check: has("stdout", "\n{}\n") },
  { name: "channel ls --format=text --json: --json wins", args: ["channel", "ls", "--format=text", "--json"], fixtures: CH },
  { name: "channel ls --json: numbers, key order and escapes as JSON.stringify writes them", args: ["channel", "ls", "--json"], fixtures: { [LIST]: { __raw: RAW_CHANNELS } }, check: has("stdout", '"2":"two"') },
  { name: "channel ls: the same as text", args: ["channel", "ls"], fixtures: { [LIST]: { __raw: RAW_CHANNELS } } },
  { name: "channel ls --as-user", args: ["channel", "ls", "--as-user"], fixtures: CH },
  {
    name: "channel ls: every page", args: ["channel", "ls", "--all"],
    fixtures: { [LIST]: page("channels", CHANNELS.slice(0, 3), "p2"), [after(LIST, "p2")]: page("channels", CHANNELS.slice(3, 6), 7), [after(LIST, "7")]: page("channels", CHANNELS.slice(6), "") },
    check: requested("conversations.list", 3),
  },
  { name: "channel ls: no channels at all", args: ["channel", "ls"], fixtures: { [LIST]: { ok: true } } },
  { name: "channel ls: Slack's error", args: ["channel", "ls"], fixtures: { [LIST]: { ok: false, error: "missing_scope" } }, check: all(exits(1), has("stderr", "Slack error on conversations.list?limit=200&types=public_channel%2Cprivate_channel%2Cim%2Cmpim: missing_scope")) },
  { name: "channel ls: a bot token without the scope", args: ["channel", "ls"], env: { SLACK_TOKEN: "xoxb-bot" }, fixtures: { [LIST]: { ok: false, error: "missing_scope" } }, check: has("stderr", "this bot token lacks") },
  { name: "channel ls: rate limited, then answered", args: ["channel", "ls"], fixtures: { [LIST]: { __sequence: [{ __status: 429, __retryAfter: 0, ok: false }, page("channels", CHANNELS)] } }, check: has("stderr", "— waiting") },
  { name: "channel ls: rate limited past the budget", args: ["channel", "ls"], env: { SLACK_RATELIMIT_WAIT_SEC: "0" }, fixtures: { [LIST]: { __status: 429, __headers: { "retry-after": "5" }, ok: false } }, check: exits(1) },
  { name: "channel ls: no token", args: ["channel", "ls"], env: { SLACK_TOKEN: null }, check: all(exits(1), has("stderr", "No Slack token found")) },
  { name: "channel ls -w: a desktop profile sends its cookie", args: ["channel", "ls", "-w", "acme-alice"], files: PROFILES_FILE, env: { SLACK_TOKEN: null }, fixtures: CH, check: (o) => expect(o.requests[0]?.cookie).toBe("d=xoxd-shared") },
  { name: "channel ls -w names a missing profile", args: ["channel", "ls", "-w", "gone"], files: PROFILES_FILE, check: exits(1) },
];

// ─────────────────────────────── channel get ───────────────────────────────

const NAMED_CHANNELS = [
  { id: "C00000001", name: "General" },
  { id: "C00000002", name: "random" },
  { id: "C00000005", name: "ΣΤΑΘΗΣ-team" },
  { id: "C00000006" },
];
const IM_LIST = [
  { id: "D00000001", user: "U00000001" },
  { id: "D00000009", user: "U00000009" },
  { id: "D0000000E", user: "U0000000E" },
  { id: "D0000000F", user: "U0000000F" },
  { id: "D00000010" },
];
const MEMBERS = [
  { id: "U00000001", name: "alice", real_name: "Alice Example", profile: { display_name: "Alice", real_name: "Alice Example", email: "alice@example.com" }, tz: "Asia/Tokyo", team_id: "T00000001" },
  { id: "U00000002", name: "bob", profile: { display_name: "", real_name: "Bob Example" }, tz: "America/New_York", team_id: "T00000001", is_restricted: true },
  { id: "U00000003", name: "deploy_bot", profile: { display_name: "Deploy-Bot" }, team_id: "T00000001" },
  { id: "U00000009", name: "me", profile: { real_name: "Me Myself" }, team_id: "T00000001" },
  { id: "U0000000A", name: "stathis", profile: { real_name: "ΣΤΑΘΗΣ Παπαδόπουλος" }, team_id: "T00000001" },
];
const INFOS: InlineFixtures = {
  [info("U00000001")]: { ok: true, user: MEMBERS[0] },
  [info("U00000002")]: { ok: true, user: MEMBERS[1] },
  [info("U00000009")]: { ok: true, user: MEMBERS[3] },
  [info("U0000000E")]: { ok: true, user: { id: "U0000000E", name: "ext.partner", real_name: "Erin External", profile: { display_name: "Erin", phone: "+81 3", title: "Partner" }, team_id: "T00000009", tz: "Europe/Paris" } },
  [info("U0000000F")]: { ok: false, error: "user_not_found" },
};
const CHANNEL_INFO = (id: string, extra: Record<string, unknown> = {}) => ({ ok: true, channel: { id, name: "general", topic: { value: "Today's topic" }, purpose: { value: "Company-wide" }, num_members: 42, is_private: false, ...extra } });
const WORLD: InlineFixtures = {
  ...AUTH, ...INFOS,
  [NAMED]: page("channels", NAMED_CHANNELS),
  [IMS]: page("channels", IM_LIST),
  [USERS_LIST]: page("members", MEMBERS),
  "conversations.info": CHANNEL_INFO("C00000001"),
  [chInfo("D00000001")]: { ok: true, channel: { id: "D00000001", is_im: true, user: "U00000001", is_private: true } },
  [chInfo("G00000001")]: { ok: true, channel: { id: "G00000001", name: "secret", is_private: true, member_count: 3, num_members: null, topic: { value: 7 }, purpose: { value: { a: 1 } } } },
};
const NO_SELF_DM: InlineFixtures = { ...WORLD, [IMS]: page("channels", IM_LIST.filter((c) => c.user !== "U00000009")) };

const CHANNEL_GET: Case[] = [
  { name: "channel get C00000001: an id is used as it is", args: ["channel", "get", "C00000001"], fixtures: WORLD, check: all(exits(0), has("stdout", "#general  C00000001\ntopic:   Today's topic\npurpose: Company-wide\nmembers: 42\nprivate: false\n"), requested("conversations.list", 0)) },
  { name: "channel get #C00000001: an id with a #", args: ["channel", "get", "#C00000001"], fixtures: WORLD },
  { name: "channel get general: a bare name is a #name, found ignoring case", args: ["channel", "get", "general"], fixtures: WORLD, check: has("stdout", "C00000001") },
  { name: "channel get #GENERAL", args: ["channel", "get", "#GENERAL"], fixtures: WORLD },
  { name: "channel get #random past a channel name with a capital sigma", args: ["channel", "get", "#random"], fixtures: { ...WORLD, [NAMED]: page("channels", [{ id: "C00000005", name: "ΣΤΑΘΗΣ-team" }, { id: "C00000002", name: "random" }]) } },
  { name: "channel get #random on the second page", args: ["channel", "get", "#random"], fixtures: { ...WORLD, [NAMED]: page("channels", NAMED_CHANNELS.slice(0, 1), "next"), [after(NAMED, "next")]: page("channels", NAMED_CHANNELS.slice(1)) }, check: requested("conversations.list", 2) },
  { name: "channel get #: the channel without a name", args: ["channel", "get", "#"], fixtures: WORLD, check: has("stdout", "C00000006") },
  { name: "channel get \"\"", args: ["channel", "get", ""], fixtures: WORLD },
  { name: "channel get #nope: not found", args: ["channel", "get", "#nope"], fixtures: WORLD, check: all(exits(1), has("stderr", "channel not found: #nope")) },
  { name: "channel get Cfoo: neither an id nor a name", args: ["channel", "get", "Cfoo"], fixtures: WORLD, check: has("stderr", "Target must start with # or @ (or be a Slack URL/ID), got: Cfoo") },
  { name: "channel get G00000001: odd field types", args: ["channel", "get", "G00000001"], fixtures: WORLD, check: has("stdout", "members: 3") },
  { name: "channel get D00000001: a DM", args: ["channel", "get", "D00000001"], fixtures: WORLD, check: has("stdout", "@D00000001  D00000001") },
  {
    name: "channel get: empty and falsy fields", args: ["channel", "get", "C00000007"],
    fixtures: { ...WORLD, [chInfo("C00000007")]: { ok: true, channel: { name: 5, topic: "nope", purpose: { value: null }, num_members: 0, member_count: 9, is_private: "true" } } },
  },
  { name: "channel get: num_members []", args: ["channel", "get", "C00000007"], fixtures: { ...WORLD, [chInfo("C00000007")]: { ok: true, channel: { name: "x", num_members: [], topic: { value: [1, [2, null], {}] } } } } },
  { name: "channel get: no channel in the answer", args: ["channel", "get", "C00000007"], fixtures: { ...WORLD, [chInfo("C00000007")]: { ok: true, channel: "nope" } } },
  { name: "channel get: conversations.info fails", args: ["channel", "get", "C00000008"], fixtures: { ...WORLD, [chInfo("C00000008")]: { ok: false, error: "channel_not_found" } }, check: has("stderr", "Slack error on conversations.info?channel=C00000008: channel_not_found") },
  // Permalinks: the bare form gets a `#`, which the permalink parser does not mind.
  { name: "channel get <permalink>", args: ["channel", "get", "https://acme.slack.com/archives/C00000002/p1700000000000100"], fixtures: WORLD, check: (o) => expect(o.requests.map((r) => r.params.channel)).toEqual(["C00000002"]) },
  { name: "channel get <permalink?thread_ts&cid>", args: ["channel", "get", "https://acme.slack.com/archives/C00000002/p1700000000000100?thread_ts=1699999999.000001&cid=C00000003"], fixtures: WORLD },
  { name: "channel get <app.slack.com link>", args: ["channel", "get", "https://app.slack.com/client/T00000001/G00000001"], fixtures: WORLD },
  { name: "channel get <permalink with an empty cid>: the whole text is a name", args: ["channel", "get", "https://acme.slack.com/archives/C00000002?cid="], fixtures: WORLD, check: has("stderr", "channel not found: #https://") },
  // People: the DM with them.
  { name: "channel get @me: the DM with yourself", args: ["channel", "get", "@me"], fixtures: WORLD, check: (o) => expect(o.requests.map((r) => r.method)).toEqual(["auth.test", "conversations.list", "conversations.info"]) },
  { name: "channel get @YOU", args: ["channel", "get", "@YOU"], fixtures: WORLD },
  { name: "channel get @m-e_: your own handle, loosely", args: ["channel", "get", "@M-e_"], fixtures: WORLD },
  {
    name: "channel get @me without a DM: conversations.open, a JSON POST", args: ["channel", "get", "@me"], fixtures: NO_SELF_DM,
    check: (o) => expect(o.requests.find((r) => r.method === "conversations.open")).toMatchObject({ http: "POST", body: '{"users":"U00000009"}', contentType: "application/json" }),
  },
  { name: "channel get @me: conversations.open refused", args: ["channel", "get", "@me"], fixtures: { ...NO_SELF_DM, "conversations.open": { ok: false, error: "restricted_action" } }, check: all(exits(1), has("stderr", "Slack error on conversations.open: restricted_action")) },
  { name: "channel get @me: conversations.open without a channel", args: ["channel", "get", "@me"], fixtures: { ...NO_SELF_DM, "conversations.open": { ok: true, channel: {} } }, check: has("stderr", "Failed to open DM with user U00000009") },
  { name: "channel get @me: auth.test without user_id", args: ["channel", "get", "@me"], fixtures: { ...WORLD, "auth.test": { ok: true, user: "me" } }, check: has("stderr", "auth.test did not return user_id") },
  { name: "channel get @alice: a name in users.list", args: ["channel", "get", "@alice"], fixtures: WORLD, check: has("stdout", "@D00000001  D00000001") },
  { name: "channel get \"@Alice Example\": the real name", args: ["channel", "get", "@Alice Example"], fixtures: WORLD },
  { name: "channel get @deploybot: the display name, loosely", args: ["channel", "get", "@deploybot"], fixtures: WORLD, check: has("stderr", "No existing DM with @deploybot (U00000003). Open it once in Slack first.") },
  { name: "channel get @erin: a Slack Connect partner, from the DM scan", args: ["channel", "get", "@erin"], fixtures: WORLD, check: (o) => expect(o.requests.at(-1)?.params.channel).toBe("D0000000E") },
  { name: "channel get @nobody: what was searched", args: ["channel", "get", "@nobody"], fixtures: WORLD, check: all(exits(1), has("stderr", "searched 5 workspace account(s) and 2 Slack Connect DM partner(s)"), has("stderr", "1 DM partner profile(s) could not be read")) },
  { name: "channel get @nobody: users.list empty", args: ["channel", "get", "@nobody"], fixtures: { ...WORLD, [USERS_LIST]: { ok: true, members: [] } }, check: has("stderr", "Cannot resolve @nobody: users.list returned no members at all") },
  {
    name: "channel get @nobody: users.list paged, no IMs", args: ["channel", "get", "@nobody"],
    fixtures: { ...WORLD, [USERS_LIST]: page("members", MEMBERS.slice(0, 2), "u2"), [after(USERS_LIST, "u2")]: page("members", MEMBERS.slice(2)), [IMS]: { ok: true, channels: [] } },
    check: has("stderr", "searched 5 workspace account(s), none matched."),
  },
  { name: "channel get @nobody: rate limited in the DM scan", args: ["channel", "get", "@nobody"], env: { SLACK_RATELIMIT_WAIT_SEC: "0" }, fixtures: { ...WORLD, [info("U0000000E")]: { __status: 429, __headers: { "retry-after": "3" }, ok: false } }, check: has("stderr", "Slack rate limited on users.info?user=U0000000E — retry after 3s") },
  { name: "channel get @stathis: a capital sigma in a real name", args: ["channel", "get", "@stathis"], fixtures: { ...WORLD, [IMS]: page("channels", [{ id: "D0000000A", user: "U0000000A" }]) } },
  { name: "channel get @U00000001: an id with an @ is a person", args: ["channel", "get", "@U00000001"], fixtures: WORLD, check: requested("auth.test", 0) },
  { name: "channel get @U00000002: no DM with them", args: ["channel", "get", "@U00000002"], fixtures: WORLD, check: has("stderr", "No existing DM with U00000002. Open it once in Slack first.") },
  { name: "channel get @alice: the IM list paged", args: ["channel", "get", "@alice"], fixtures: { ...WORLD, [IMS]: page("channels", IM_LIST.slice(1), "i2"), [after(IMS, "i2")]: page("channels", IM_LIST.slice(0, 1)) }, check: requested("conversations.list", 2) },
  { name: "channel get @alice -w: a desktop profile", args: ["channel", "get", "@alice", "-w", "acme-alice"], files: PROFILES_FILE, env: { SLACK_TOKEN: null }, fixtures: WORLD },
];

// ─────────────────────────────── user ls / get ───────────────────────────────

const ROSTER = [
  ...MEMBERS,
  { id: "U00000004", name: "dave", deleted: true },
  { id: "U00000005", name: "a-bot", is_bot: true },
  { id: "USLACKBOT", name: "slackbot" },
  { id: "U00000006", name: "ext", profile: { display_name: "Ext Person", email: "ext@other.example" }, team_id: "T00000009", tz: "Asia/Kolkata" },
  { id: "U00000007", name: "stranger", is_stranger: true },
  { id: "U00000008", profile: { real_name: "Nameless", display_name: 0, email: ["a", "b"] }, tz: "Asia/Tokyo", is_ultra_restricted: true },
  { name: "no-id", profile: { real_name: true } },
  null, 5, "str",
];
const ROSTER_FX: InlineFixtures = { ...AUTH, [USERS_LIST]: page("members", ROSTER) };
const RAW_ROSTER = String.raw`{"ok":true,"members":[{"b":1,"2":"two","id":"U00000001","name":"alice","n":[1.0,-0,12345678901234567890,1e21],"profile":{"real_name":"A \"q\" \\ \u2028","x":{}},"text":"line\nnext\n\nend","empty":[],"nested":[[1,[2]],{"k":[]}]}]}`;
const EXT: InlineFixtures = {
  ...ROSTER_FX,
  [LIST]: page("channels", [
    { id: "C00000010", name: "shared-1", is_ext_shared: true },
    { id: "C00000011", name: "shared-2", is_ext_shared: true },
    { id: "C00000012", name: "", is_ext_shared: true },
    { id: "C00000013", name: "internal" },
    { id: "C00000014", name: "unreadable", is_ext_shared: true },
  ]),
  [k("conversations.members", { channel: "C00000010", limit: "200" })]: page("members", ["U00000001", "U0000000E", "U0000000G"], "m2"),
  [k("conversations.members", { channel: "C00000010", limit: "200", cursor: "m2" })]: page("members", ["U0000000H", "U0000000E"]),
  [k("conversations.members", { channel: "C00000011", limit: "200" })]: page("members", ["U0000000I", "undefined"]),
  [k("conversations.members", { channel: "C00000014", limit: "200" })]: { ok: false, error: "not_in_channel" },
  [info("U0000000E")]: INFOS[info("U0000000E")],
  [info("U0000000G")]: { ok: false, error: "user_not_found" },
  [info("U0000000H")]: { ok: true, user: { name: "no-id" } },
  [info("U0000000I")]: { ok: true, user: { id: "U0000000I", name: "ivy", profile: { display_name: "Ivy" }, team_id: "T00000009", is_stranger: true } },
};

const USER_LS: Case[] = [
  { name: "user ls: the roster, local zone hidden", args: ["user", "ls"], fixtures: ROSTER_FX, check: all(exits(0), has("stdout", "@alice  U00000001  Alice / Alice Example  alice@example.com\n"), has("stdout", "[external:T00000009]"), has("stdout", "[single-channel guest]")) },
  { name: "usr list --as-user", args: ["usr", "list", "--as-user"], fixtures: ROSTER_FX },
  { name: "user ls -n 3", args: ["user", "ls", "-n", "3"], fixtures: ROSTER_FX },
  { name: "user ls --limit=0", args: ["user", "ls", "--limit=0"], fixtures: ROSTER_FX },
  { name: "user ls -f ALI: name, real name or email", args: ["user", "ls", "-f", "ALI"], fixtures: ROSTER_FX },
  { name: "user ls --filter example: the emails too", args: ["user", "ls", "--filter", "example"], fixtures: ROSTER_FX, check: has("stdout", "@ext") },
  { name: "user ls --filter ΠΑΠΑΔ: lower-cased past ASCII", args: ["user", "ls", "--filter", "ΠΑΠΑΔ"], fixtures: ROSTER_FX, check: has("stdout", "@stathis") },
  { name: "user ls --json", args: ["user", "ls", "--json"], fixtures: ROSTER_FX, check: has("stdout", '{"id":"U00000001","name":"alice"') },
  { name: "user ls --format jsonl -f a", args: ["user", "ls", "--format", "jsonl", "-f", "a"], fixtures: ROSTER_FX },
  { name: "user ls --format yaml", args: ["user", "ls", "--format", "yaml"], fixtures: ROSTER_FX, check: has("stdout", "---\nid: U00000001\nname: alice\n") },
  { name: "user ls --json: numbers, key order and escapes", args: ["user", "ls", "--json"], fixtures: { [USERS_LIST]: { __raw: RAW_ROSTER } } },
  { name: "user ls --format yaml: the same", args: ["user", "ls", "--format=yaml"], fixtures: { [USERS_LIST]: { __raw: RAW_ROSTER } }, check: has("stdout", "text: |\n  line\n  next\n  \n  end") },
  { name: "user ls: the same as text", args: ["user", "ls"], fixtures: { [USERS_LIST]: { __raw: RAW_ROSTER } } },
  { name: "user ls: the first member's team is yours", args: ["user", "ls"], fixtures: { [USERS_LIST]: page("members", [MEMBERS[1], { ...MEMBERS[0], team_id: "T00000002" }, { id: "U0000000X", name: "x", team_id: "" }]) } },
  { name: "user ls: every page", args: ["user", "ls"], fixtures: { [USERS_LIST]: page("members", ROSTER.slice(0, 4), "u2"), [after(USERS_LIST, "u2")]: page("members", ROSTER.slice(4)) }, check: requested("users.list", 2) },
  { name: "user ls: no members", args: ["user", "ls"], fixtures: { [USERS_LIST]: { ok: true } } },
  { name: "user ls: Slack's error", args: ["user", "ls"], fixtures: { [USERS_LIST]: { ok: false, error: "missing_scope" } }, check: exits(1) },
  { name: "user ls: a desktop token without its cookie", args: ["user", "ls"], env: { SLACK_TOKEN: "xoxc-x" }, fixtures: { [USERS_LIST]: { ok: false, error: "invalid_auth" } }, check: has("stderr", "Desktop app token") },
  { name: "user ls -w: a desktop profile", args: ["user", "ls", "-w", "acme-alice"], files: PROFILES_FILE, env: { SLACK_TOKEN: null }, fixtures: ROSTER_FX, check: (o) => expect(o.requests[0]?.cookie).toBe("d=xoxd-shared") },
  // The local zone, as bun names it from TZ: Asia/Kolkata, but Asia/Calcutta
  // on macOS, where bun asks Apple's ICU (rs/src/tznames_macos.rs). The one
  // bun names is not shown, the other is.
  {
    name: "user ls: TZ=Asia/Calcutta is Asia/Kolkata (Asia/Calcutta on macOS)", args: ["user", "ls"], env: { TZ: "Asia/Calcutta" },
    fixtures: { [USERS_LIST]: page("members", [{ ...MEMBERS[0], tz: "Asia/Kolkata" }, { ...MEMBERS[1], tz: "Asia/Calcutta" }]) },
    check: (o) => {
      const [local, other] = process.platform === "darwin" ? ["Asia/Calcutta", "Asia/Kolkata"] : ["Asia/Kolkata", "Asia/Calcutta"];
      expect(o.stdout).not.toContain(local);
      expect(o.stdout).toContain(other);
    },
  },
  { name: "user ls: TZ=Etc/UTC is UTC", args: ["user", "ls"], env: { TZ: "Etc/UTC" }, fixtures: { [USERS_LIST]: page("members", [{ ...MEMBERS[0], tz: "UTC" }, { ...MEMBERS[1], tz: "Etc/UTC" }]) } },
  { name: "user ls: TZ=US/Pacific", args: ["user", "ls"], env: { TZ: "US/Pacific" }, fixtures: { [USERS_LIST]: page("members", [{ ...MEMBERS[0], tz: "America/Los_Angeles" }, { ...MEMBERS[1], tz: "US/Pacific" }]) } },
  { name: "user ls: no one has a zone, any TZ", args: ["user", "ls"], env: { TZ: "Not/AZone" }, fixtures: { [USERS_LIST]: page("members", [MEMBERS[2]]) } },
  // TZ bun's table has no row for (rs/src/tz.rs startup_zone): a `:` before
  // a name is dropped; a name in another case is the zone as ICU spells it
  // (not canonical: `asia/calcutta` is Asia/Calcutta on Linux too), but on
  // Windows both are UTC; a name no zone has is UTC; a POSIX rule is no
  // name, and the machine's zone.
  ...([
    [":Asia/Tokyo", "Asia/Tokyo"], ["asia/calcutta", "Asia/Kolkata"], ["Not/AZone", "UTC"], ["", "UTC"], ["JST-9", "Asia/Tokyo"], ["<+09>-9", "Asia/Tokyo"],
    ["EST5EDT", "America/New_York"], ["est5edt", "America/New_York"], ["Africa/Monrovia", "Africa/Monrovia"], ["Factory", "UTC"],
  ] as const).map(([tz, near]): Case => ({
    name: `user ls: TZ=${JSON.stringify(tz)}`, args: ["user", "ls"], env: { TZ: tz },
    fixtures: { [USERS_LIST]: page("members", [{ ...MEMBERS[0], tz: near }, { ...MEMBERS[1], tz: "UTC" }, { ...MEMBERS[2], tz: "Asia/Calcutta" }, { ...MEMBERS[4], tz: "Asia/Tokyo" }]) },
  })),
  // TZ in a dotenv file ts/cli.ts reads: never set, as bun's process.env
  // has `TZ` in it even when it is unset; the zone is the machine's.
  { name: "user ls: TZ from a dotenv file", args: ["user", "ls"], env: { TZ: null }, files: { ".config/slack-cli/.env": "TZ=Asia/Tokyo\n" }, fixtures: ROSTER_FX },
  { name: "user ls: TZ from a dotenv file, another zone", args: ["user", "ls"], env: { TZ: null }, files: { ".config/slack-cli/.env": "TZ=America/New_York\n" }, fixtures: ROSTER_FX },
  { name: "user ls: TZ from a dotenv file, in another case", args: ["user", "ls"], env: { TZ: null }, files: { ".config/slack-cli/.env": "TZ=america/new_york\n" }, fixtures: ROSTER_FX },
  { name: "user ls: TZ from a dotenv file, a zone bun does not know", args: ["user", "ls"], env: { TZ: null }, files: { ".config/slack-cli/.env": "TZ=Not/AZone\n" }, fixtures: ROSTER_FX },
  // --external: the members of the shared channels users.list does not have.
  { name: "user ls --external", args: ["user", "ls", "--external"], fixtures: EXT, check: all(has("stdout", "@ext.partner"), has("stdout", "@ivy"), requested("conversations.members", 4)) },
  { name: "user ls --external --json", args: ["user", "ls", "--external", "--json"], fixtures: EXT },
  { name: "user ls --external: conversations.list fails", args: ["user", "ls", "--external"], fixtures: { ...EXT, [LIST]: { ok: false, error: "missing_scope" } }, check: exits(1) },
  { name: "user ls --external: no shared channels", args: ["user", "ls", "--external", "-n", "2"], fixtures: { ...EXT, [LIST]: page("channels", []) } },
];

const USER_GET: Case[] = [
  { name: "user get alice", args: ["user", "get", "alice"], fixtures: WORLD, check: all(exits(0), has("stdout", "@alice  U00000001\nname:  Alice / Alice Example\nemail: alice@example.com\n")) },
  { name: "usr get @Alice", args: ["usr", "get", "@Alice"], fixtures: WORLD },
  { name: "user get U00000002: an id", args: ["user", "get", "U00000002"], fixtures: WORLD, check: all(has("stdout", "tz:    America/New_York"), requested("auth.test", 0)) },
  { name: "user get @U00000002", args: ["user", "get", "@U00000002"], fixtures: WORLD },
  { name: "user get me", args: ["user", "get", "me"], fixtures: WORLD, check: has("stdout", "@me  U00000009") },
  { name: "user get @you", args: ["user", "get", "@you"], fixtures: WORLD },
  { name: "user get \"\": yourself by your empty handle", args: ["user", "get", ""], fixtures: { ...WORLD, "auth.test": { ok: true, user_id: "U00000009" } } },
  { name: "user get erin: a Slack Connect partner", args: ["user", "get", "erin"], fixtures: WORLD, check: all(has("stdout", "phone: +81 3\ntitle: Partner\ntz:    Europe/Paris")) },
  { name: "user get nobody", args: ["user", "get", "nobody"], fixtures: WORLD, check: all(exits(1), has("stderr", "User not found: @nobody")) },
  { name: "user get nobody: users.list empty", args: ["user", "get", "nobody"], fixtures: { ...WORLD, [USERS_LIST]: { ok: true, members: [] } }, check: has("stderr", "Cannot resolve @nobody") },
  { name: "user get me: auth.test without user_id", args: ["user", "get", "me"], fixtures: { ...WORLD, "auth.test": { ok: true } }, check: has("stderr", "auth.test did not return user_id") },
  { name: "user get alice: auth.test fails", args: ["user", "get", "alice"], fixtures: { ...WORLD, "auth.test": { ok: false, error: "invalid_auth" } }, check: has("stderr", "Slack error on auth.test?: invalid_auth") },
  { name: "user get U00000003: users.info fails", args: ["user", "get", "U00000003"], fixtures: WORLD, check: all(exits(1), has("stderr", "Slack error on users.info?user=U00000003")) },
  {
    name: "user get: odd fields", args: ["user", "get", "U0000000X"],
    fixtures: { ...WORLD, [info("U0000000X")]: { ok: true, user: { profile: { display_name: "same", real_name: "same", email: 0, phone: [1, 2], title: { a: 1 } }, tz: null } } },
  },
  { name: "user get: the handle and the names alike", args: ["user", "get", "U0000000X"], fixtures: { ...WORLD, [info("U0000000X")]: { ok: true, user: { id: 5, name: "x", profile: { display_name: "x", real_name: "y" }, tz: "Asia/Tokyo" } } } },
  { name: "user get: no user in the answer", args: ["user", "get", "U0000000X"], fixtures: { ...WORLD, [info("U0000000X")]: { ok: true } } },
  { name: "user get: a zone bun does not know is UTC", args: ["user", "get", "U00000002"], env: { TZ: "Not/AZone" }, fixtures: WORLD },
  { name: "user get: TZ=UTC and a UTC person", args: ["user", "get", "U0000000X"], env: { TZ: "UTC" }, fixtures: { ...WORLD, [info("U0000000X")]: { ok: true, user: { name: "x", tz: "UTC" } } } },
];

// ─────────────────────────────── thread, every target ───────────────────────────────

const REPLIES = { ok: true, messages: [{ type: "message", user: "U00000001", ts: "1700000000.000100", text: "parent" }, { type: "message", user: "U00000002", ts: "1700000001.000200", text: "a reply", thread_ts: "1700000000.000100" }] };
const THREADS: InlineFixtures = { ...WORLD, "conversations.replies": REPLIES };
const replyChannel = (channel: string, ts = "1700000000.000100") => (o: Outcome) => expect(o.requests.find((r) => r.method === "conversations.replies")?.params).toEqual({ channel, ts, limit: "100" });

const THREAD: Case[] = [
  { name: "thread #general: a channel name", args: ["thread", "#general", "1700000000.000100"], fixtures: THREADS, check: all(exits(0), replyChannel("C00000001")) },
  { name: "thread general: a bare name is not a target", args: ["thread", "general", "1700000000.000100"], fixtures: THREADS, check: has("stderr", "Target must start with # or @") },
  { name: "thread @alice: the DM", args: ["thread", "@alice", "1700000000.000100"], fixtures: THREADS, check: replyChannel("D00000001") },
  { name: "thread @me", args: ["thread", "@me", "1700000000.000100"], fixtures: THREADS, check: replyChannel("D00000009") },
  { name: "thread @me without a DM: opened first", args: ["thread", "@me", "1700000000.000100", "-n", "5"], fixtures: { ...NO_SELF_DM, "conversations.replies": REPLIES }, check: has("stdout", "parent") },
  { name: "thread U00000001: a bare user id is the DM", args: ["thread", "U00000001", "1700000000.000100"], fixtures: THREADS, check: replyChannel("D00000001") },
  { name: "thread U00000002: no DM", args: ["thread", "U00000002", "1700000000.000100"], fixtures: THREADS, check: exits(1) },
  { name: "thread @erin: from the DM scan", args: ["thread", "@erin", "1700000000.000100"], fixtures: THREADS, check: replyChannel("D0000000E") },
  { name: "thread @nobody", args: ["thread", "@nobody", "1700000000.000100"], fixtures: THREADS, check: exits(1) },
  { name: "thread <permalink>", args: ["thread", "https://acme.slack.com/archives/C00000002/p1700000000000100", "1700000000.000100"], fixtures: THREADS, check: replyChannel("C00000002") },
  { name: "thread C00000001 <ISO stamp>", args: ["thread", "C00000001", "2023-11-14T22:13:20.000100"], fixtures: THREADS, check: replyChannel("C00000001") },
  { name: "thread #general <ISO stamp before 1970>", args: ["thread", "#general", "1969-12-31T23:59:59.000001"], fixtures: THREADS, check: replyChannel("C00000001", "-1.000001") },
  { name: "thread C00000001 <ISO stamp on the 31st of February>", args: ["thread", "C00000001", "2026-02-31T00:00:00.000000"], fixtures: THREADS },
  { name: "thread #general <a date that is not one>", args: ["thread", "#general", "2026-13-01T00:00:00.000100"], fixtures: THREADS, check: all(exits(1), has("stderr", 'Cannot parse date in "2026-13-01T00:00:00.000100"')) },
  { name: "thread C00000001 <an ISO stamp without microseconds>", args: ["thread", "C00000001", "2026-01-01T00:00:00Z"], fixtures: THREADS, check: has("stderr", "Invalid message timestamp") },
  { name: "thread C00000001 <any other ts, as typed>", args: ["thread", "C00000001", "0x10"], fixtures: THREADS, check: replyChannel("C00000001", "0x10") },
  { name: "thread #nope", args: ["thread", "#nope", "1700000000.000100"], fixtures: THREADS, check: has("stderr", "channel not found: #nope") },
];

// ─────────────────────────── no answer, or no JSON ───────────────────────────
// ts/slack.ts fetchOrSay and jsonOrSay report these in their own words, so
// they are native: on reads, and after conversations.open has been sent.

const NOT_JSON = { __raw: "<html>bad gateway</html>" };
const FAILURES: Case[] = [
  { name: "no JSON: channel ls", args: ["channel", "ls"], fixtures: { [LIST]: NOT_JSON }, check: all(exits(1), has("stderr", "Slack error on conversations.list?limit=200&types=public_channel%2Cprivate_channel%2Cim%2Cmpim: the answer (HTTP 200) is not JSON")) },
  { name: "no JSON: channel ls, a 502", args: ["channel", "ls"], fixtures: { [LIST]: { ...NOT_JSON, __status: 502 } }, check: has("stderr", "(HTTP 502) is not JSON") },
  { name: "no JSON: channel ls, an empty body", args: ["channel", "ls"], fixtures: { [LIST]: { __raw: "" } } },
  { name: "no JSON: channel ls, the second page", args: ["channel", "ls"], fixtures: { [LIST]: page("channels", CHANNELS.slice(0, 2), "p2"), [after(LIST, "p2")]: NOT_JSON } },
  { name: "no JSON: channel get #general", args: ["channel", "get", "#general"], fixtures: { ...WORLD, [NAMED]: NOT_JSON } },
  { name: "no JSON: channel get, conversations.info", args: ["channel", "get", "C00000001"], fixtures: { ...WORLD, "conversations.info": NOT_JSON }, check: has("stderr", "Slack error on conversations.info?channel=C00000001: the answer (HTTP 200) is not JSON") },
  { name: "no JSON: channel get @nobody, a partner's users.info is skipped", args: ["channel", "get", "@nobody"], fixtures: { ...WORLD, [info("U0000000E")]: NOT_JSON }, check: has("stderr", "2 DM partner profile(s) could not be read") },
  { name: "no JSON: user ls", args: ["user", "ls"], fixtures: { [USERS_LIST]: NOT_JSON }, check: exits(1) },
  { name: "no JSON: user ls --external skips what it cannot read", args: ["user", "ls", "--external"], fixtures: { ...EXT, [k("conversations.members", { channel: "C00000011", limit: "200" })]: NOT_JSON, [info("U0000000E")]: NOT_JSON } },
  { name: "no JSON: user get, auth.test", args: ["user", "get", "alice"], fixtures: { ...WORLD, "auth.test": NOT_JSON }, check: has("stderr", "Slack error on auth.test?: the answer (HTTP 200) is not JSON") },
  { name: "no JSON: thread, conversations.replies", args: ["thread", "#general", "1700000000.000100"], fixtures: { ...THREADS, "conversations.replies": NOT_JSON } },
  { name: "no JSON: thread, an author's users.info is the id", args: ["thread", "C00000001", "1700000000.000100"], fixtures: { ...THREADS, [info("U00000001")]: NOT_JSON } },
  { name: "no answer: channel ls, nothing listening", args: ["channel", "ls"], env: { SLACK_API_BASE: "http://127.0.0.1:1/api" }, check: all(exits(1), has("stderr", "Slack request failed on conversations.list?limit=200&types=public_channel%2Cprivate_channel%2Cim%2Cmpim: no answer from http://127.0.0.1:1")) },
  { name: "no answer: user get, an empty SLACK_API_BASE", args: ["user", "get", "alice"], env: { SLACK_API_BASE: "" }, check: has("stderr", "no answer from /auth.test?") },
  { name: "no answer: thread, a base that is not a URL", args: ["thread", "@alice", "1700000000.000100"], env: { SLACK_API_BASE: "not a url" }, check: has("stderr", "no answer from not a url/auth.test?") },
  // After the write: what the TypeScript prints, exactly.
  {
    name: "after the write: conversations.open answers with something that is not JSON", args: ["channel", "get", "@me"], fixtures: { ...NO_SELF_DM, "conversations.open": NOT_JSON },
    check: all(exits(1), has("stderr", "Slack error on conversations.open: the answer (HTTP 200) is not JSON"), requested("conversations.open", 1)),
  },
  { name: "after the write: a 502 from conversations.open", args: ["thread", "@me", "1700000000.000100"], fixtures: { ...NO_SELF_DM, "conversations.open": { ...NOT_JSON, __status: 502 }, "conversations.replies": REPLIES }, check: has("stderr", "(HTTP 502)") },
  { name: "after the write: conversations.info is not JSON", args: ["channel", "get", "@me"], fixtures: { ...NO_SELF_DM, [chInfo("C00000099")]: NOT_JSON }, check: has("stderr", "Slack error on conversations.info?channel=C00000099: the answer (HTTP 200) is not JSON") },
  { name: "after the write: conversations.replies is not JSON", args: ["thread", "@me", "1700000000.000100"], fixtures: { ...NO_SELF_DM, "conversations.replies": NOT_JSON }, check: exits(1) },
];

// ─────────────────────────────── settings.yml and @who ───────────────────────────────
// main()'s steps before the handler are rs/src/middleware.rs's: these only
// show that the commands go through them (tests/parity/global.test.ts holds
// the rest).

const IDENTITIES = "identities:\n  deploy-bot: { kind: bot, env_file: ~/bot.env }\n  carol: { kind: user, env: CAROL_TOKEN }\n";
const ID_FILES = { ".config/slack-hub/settings.yml": IDENTITIES, "bot.env": "SLACK_BOT_TOKEN=xoxb-deploy\n" };
const auth = (a: string) => (o: Outcome) => expect(o.requests.every((r) => r.auth === `Bearer ${a}`)).toBe(true);

const SETTINGS: Case[] = [
  { name: "settings: user ls with a global settings.yml", args: ["user", "ls"], files: { ".config/slack-hub/settings.yml": "x: 1\n" }, fixtures: ROSTER_FX },
  { name: "settings: channel get with the nearest .slack-hub/", args: ["channel", "get", "#general"], files: { "work/.slack-hub/settings.yml": "prefix: \"[lane]\"\nchannel: C00000002\n" }, fixtures: WORLD },
  { name: "@who: @deploy-bot channel ls acts with its bot token", args: ["@deploy-bot", "channel", "ls"], files: ID_FILES, fixtures: CH, check: all(exits(0), auth("xoxb-deploy")) },
  { name: "@who: @carol user get alice", args: ["@carol", "user", "get", "alice"], env: { CAROL_TOKEN: "xoxp-carol" }, files: ID_FILES, fixtures: WORLD, check: auth("xoxp-carol") },
  { name: "@who: @carol thread @alice", args: ["@carol", "thread", "@alice", "1700000000.000100"], env: { CAROL_TOKEN: "xoxp-carol" }, files: ID_FILES, fixtures: THREADS, check: auth("xoxp-carol") },
  { name: "@who: an unknown identity, before anything else", args: ["@nobody", "ch", "list"], files: ID_FILES, check: all(exits(2), has("stderr", "Known: @carol, @deploy-bot")) },
  { name: "@who: a user identity without its token", args: ["@carol", "usr", "ls"], files: ID_FILES, check: exits(2) },
];

// ─────────────────────────────── hand-back ───────────────────────────────

// What yargs answers (rs/src/yargs.rs): help, and the usage errors before or
// after the middleware; and what it parses that the old per-command parser
// could not (`-n5`, `--all false`, a filter with no value, a flag given twice).
const COMMAND_LINE: Case[] = [
  ...[
    ["channel"], ["channels"], ["channel", "--help"], ["channel", "ls", "--help"], ["channel", "ls", "extra"], ["channel", "ls", "--format", "xml"],
    ["channel", "get"], ["channel", "get", "a", "b"], ["user"], ["usr"], ["user", "ls", "--format", "csv"], ["user", "ls", "--json", "--format", "csv"],
    ["user", "ls", "x"], ["user", "get"], ["user", "get", "a", "b"], ["user", "info", "a"], ["usr", "get", "--help"],
  ].map((args) => ({ name: `yargs: ${args.join(" ")}`, args, check: (o: Outcome) => expect(o.requests).toEqual([]) })),
  ...[
    ["channel", "ls", "-n5"], ["channel", "ls", "-n=2"], ["channel", "ls", "--limit", "1e1"], ["channel", "ls", "--all", "false"], ["channel", "ls", "--all", "true"],
    ["channel", "ls", "--no-all"], ["channel", "ls", "-f"], ["channel", "ls", "-f", ""], ["channel", "ls", "-f", "123"], ["channel", "ls", "--json", "--json"],
    ["ch", "ls", "--json=false"], ["channel", "--all", "ls"],
  ].map((args) => ({ name: `parsed: ${args.join(" ")}`, args, fixtures: CH })),
  { name: "parsed: channel -w x ls (a global option before the subcommand)", args: ["channel", "-w", "x", "ls"], files: PROFILES_FILE, check: has("stderr", 'Workspace "x" not found') },
  { name: "parsed: channel get -- -x", args: ["channel", "get", "--", "-x"], fixtures: WORLD },
  { name: "parsed: user ls --external true", args: ["user", "ls", "--external", "true"], fixtures: EXT },
  { name: "parsed: user ls --external false -n1", args: ["user", "ls", "--external", "false", "-n1"], fixtures: EXT },
  { name: "parsed: user ls -f", args: ["user", "ls", "-f"], fixtures: ROSTER_FX },
  { name: "parsed: thread @alice <ts> -n5", args: ["thread", "@alice", "1700000000.000100", "-n5"], fixtures: THREADS },
];

// Any number yargs makes of --limit is sliced with as `slice(0, limit)` does
// (from the end when negative); a value given twice is the array the
// TypeScript carries on with (`toLowerCase` of a --filter array fails in
// JavaScriptCore's words).
const SHAPES: Case[] = [
  { name: "channel ls -n -1", args: ["channel", "ls", "-n", "-1"], fixtures: CH },
  { name: "channel ls -n 1.5", args: ["channel", "ls", "-n", "1.5"], fixtures: CH },
  { name: "channel ls -n 1 -n 2: nothing", args: ["channel", "ls", "-n", "1", "-n", "2"], fixtures: CH },
  { name: "channel ls -f a -f b", args: ["channel", "ls", "-f", "a", "-f", "b"], fixtures: CH, check: exits(1) },
  { name: "channel ls --format text --format jsonl", args: ["channel", "ls", "--format", "text", "--format", "jsonl"], fixtures: CH },
  { name: "user ls --filter a --filter b", args: ["user", "ls", "--filter", "a", "--filter", "b"], fixtures: ROSTER_FX, check: exits(1) },
  { name: "user ls --limit 1e10", args: ["user", "ls", "--limit", "1e10"], fixtures: ROSTER_FX },
  { name: "user ls -n -2 --json", args: ["user", "ls", "-n", "-2", "--json"], fixtures: ROSTER_FX },
  {
    name: "channel ls with an `updated` that is not a number", args: ["channel", "ls"],
    fixtures: { [LIST]: page("channels", [{ id: "C00000001", is_member: true, updated: 1 }, { id: "C00000002", is_member: true, updated: "soon" }, { id: "C00000003", is_member: true, updated: 3 }, { id: "C00000004", is_member: true, updated: 2 }, { id: "C00000005", is_member: true }]) },
  },
  // A member id of another type goes to users.info as `String(id)`.
  { name: "user ls --external, a member id that is not a string", args: ["user", "ls", "--external"], fixtures: { ...EXT, [k("conversations.members", { channel: "C00000011", limit: "200" })]: page("members", [5, "U0000000I", 5]) } },
];

// A local zone rs/src/tz.rs cannot name is taken for UTC: bun's answer for
// an unknown one, not for these two, where bun names Asia/Tokyo (a
// difference, until rs/src/tz.rs names every zone bun does).
const ZONES: Case[] = [
  { name: "user get, a zone bun does not know", args: ["user", "get", "U00000002"], env: { TZ: "Not/AZone" }, fixtures: WORLD },
];
const ZONES_NATIVE: NativeCase[] = [
  { name: "user ls, TZ with a leading colon", args: ["user", "ls"], env: { TZ: ":Asia/Tokyo" }, fixtures: ROSTER_FX, expect: (o) => { expect(o.exit).toBe(0); expect(o.stdout).toContain("@alice  U00000001") } },
  { name: "user ls, TZ from a dotenv file", args: ["user", "ls"], env: { TZ: null }, files: { ".config/slack-cli/.env": "TZ=Asia/Tokyo\n" }, fixtures: ROSTER_FX, expect: (o) => { expect(o.exit).toBe(0); expect(o.stdout).toContain("@alice  U00000001") } },
];

const HANDED_BACK: Route[] = [
  // NaN from yargs: rs/src/yargs.rs hands the whole command line back.
  // A lower case this binary is not sure of, before any request.
  // States and answers the TypeScript would meet in its runtime's words.
  { name: "hand-back: channel ls, SLACK_HUB_NO_NATIVE=1", args: ["channel", "ls"], env: { SLACK_HUB_NO_NATIVE: "1" } },
];

const RUNTIME: Case[] = [
  { name: "runtime: a filter with a capital sigma", args: ["channel", "ls", "-f", "Σ"] },
  { name: "runtime: a user filter in Adlam", args: ["user", "ls", "-f", "\u{1E900}"] },
  { name: "runtime: a channel name with a capital sigma", args: ["channel", "get", "#ΣΤΑΘΗΣ-team"] },
  { name: "runtime: a user name with a capital sigma", args: ["user", "get", "@Σ"] },
  { name: "runtime: channel ls with `channels` a string", args: ["channel", "ls"], fixtures: { [LIST]: { ok: true, channels: "ab" } } },
  { name: "runtime: channel ls, JSON bun reads and serde does not (a lone surrogate)", args: ["channel", "ls"], fixtures: { [LIST]: { __raw: String.raw`{"ok":true,"channels":[{"id":"C1","is_member":true,"name":"\ud800"}]}` } } },
  { name: "runtime: channel ls, a number past f64", args: ["channel", "ls"], fixtures: { [LIST]: { __raw: '{"ok":true,"channels":[{"id":"C1","is_member":true,"updated":1e400}]}' } } },
  { name: "runtime: user ls, a null answer", args: ["user", "ls"], fixtures: { [USERS_LIST]: { __raw: "null" } } },
  { name: "runtime: a base URL bun answers itself", args: ["channel", "ls"], env: { SLACK_API_BASE: "file:///nonexistent-slack-hub/api" }, skip: { win32: "bun 1.4 on Windows ends the command at a file: fetch, exit 0, nothing said" } },
  { name: "runtime: channel get #x, a null among the channels", args: ["channel", "get", "#x"], fixtures: { ...WORLD, [NAMED]: page("channels", [null]) } },
  { name: "runtime: channel get @x, a handle that is not a string", args: ["channel", "get", "@x"], fixtures: { ...WORLD, [USERS_LIST]: page("members", [{ id: "U1", name: 5 }]) } },
  { name: "runtime: channel get #σ…, a capital sigma to decide", args: ["channel", "get", "#σταθησ-team"], fixtures: WORLD },
  { name: "runtime: user get @x, a user id that is not a string", args: ["user", "get", "@me"], fixtures: { ...WORLD, "auth.test": { ok: true, user_id: 9 } } },
  { name: "runtime: user ls --filter σ, a capital sigma among the names", args: ["user", "ls", "--filter", "σ"], fixtures: ROSTER_FX },
];

// ─────────────────────────────── terminals, installs ───────────────────────────────

const TERMINAL: Case[] = [
  { name: "terminal: user ls", args: ["user", "ls"], fixtures: ROSTER_FX, check: has("stdout", "@alice") },
  { name: "terminal: channel get, not found, in red", args: ["channel", "get", "#nope"], fixtures: WORLD, check: has("stdout", "\x1b[31mchannel not found") },
];

const INSTALLED: Case[] = [
  { name: "installed: channel ls is native", args: ["channel", "ls"], fixtures: CH },
  { name: "installed: user get is native", args: ["user", "get", "erin"], fixtures: WORLD },
  { name: "installed: thread @alice is native", args: ["thread", "@alice", "1700000000.000100"], fixtures: THREADS },
];

parity("parity: channel ls", CHANNEL_LS);
parity("parity: channel get, and resolveChannel", CHANNEL_GET);
parity("parity: user ls", USER_LS);
parity("parity: user get, and resolveUserId", USER_GET);
parity("parity: thread by every target form", THREAD);
parity("parity: channel/user/thread with settings.yml and @who", SETTINGS);
parity("parity: channel/user/thread, no answer or no JSON", FAILURES);
parity("parity: channel/user/thread command lines as yargs reads them", COMMAND_LINE);
parity("parity: channel/user/thread, what JavaScript itself decides", RUNTIME);
// What the binary answers for a file: base URL on every system (on Windows
// bun 1.4 ends the command there instead, exit 0, nothing said).
native("native: a file: base URL", [
  {
    name: "channel ls, a file: base URL that is not there", args: ["channel", "ls"], env: { SLACK_API_BASE: "file:///nonexistent-slack-hub/api" },
    expect: answers({ stderr: "Slack request failed on conversations.list?limit=200&types=public_channel%2Cprivate_channel%2Cim%2Cmpim: the answer (HTTP 200) was cut off\n", exit: 1 }),
  },
]);
parity("parity: channel/user, option values and shapes", SHAPES);
parity("parity: user ls/get, a local zone not named", ZONES);
native("native: user ls, a local zone rs/src/tz.rs does not name yet", ZONES_NATIVE);
handedBack("parity: channel/user/thread shapes handed back", HANDED_BACK);
onATerminal("parity: channel/user on a terminal", TERMINAL);
nativeWithRoot("parity: channel/user/thread installed from npm", INSTALLED);

// conversations.open is a write: once it is sent, the binary cannot hand the
// invocation back (the JavaScript would send it again). Its failures are the
// TypeScript's own texts (FAILURES above), and so is a `null` answer's: the
// TypeError bun throws at `body.ok`, which rs/src/api.rs gives once the
// hand-back is gone.
parity("parity: after a write, nothing is handed back", [
  {
    name: "conversations.open answers `null`", args: ["channel", "get", "@me"], fixtures: { ...NO_SELF_DM, "conversations.open": { __raw: "null" } },
    check: all(exits(1), has("stderr", "null is not an object (evaluating 'body.ok')"), requested("conversations.open", 1)),
  },
]);

// The tables the binary answers `toLowerCase` and the local zone from were
// recorded under bun; this bun must still say the same.
describe("parity: tables recorded from bun", () => {
  for (const gen of ["unicode.gen.mjs", "tz.gen.mjs"]) {
    test(`rs/${gen} --check`, { timeout: 120_000 }, () => {
      const r = spawnSync(process.execPath, [join(ROOT, "rs", gen), "--check"], { encoding: "utf8" });
      expect({ status: r.status, stderr: r.status === 0 ? "" : r.stderr }).toEqual({ status: 0, stderr: "" });
    });
  }
});

// bun has `"TZ" in process.env` always, so the CLI's own dotenv files never set it.
parity("parity: a TZ in the CLI's dotenv files is never set", [
  { name: "user ls, TZ from a dotenv file", args: ["user", "ls"], env: { TZ: null }, files: { ".config/slack-cli/.env": "TZ=Asia/Tokyo\n" }, fixtures: ROSTER_FX },
]);

// A limit yargs reads as NaN, which channel ls reads as the TypeScript does.
parity("parity: channel ls, a limit yargs reads as NaN", [
  { name: "channel ls --limit abc", args: ["channel", "ls", "--limit", "abc"] },
]);
