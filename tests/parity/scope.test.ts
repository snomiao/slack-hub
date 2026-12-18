// Parity: the `.slack-hub/` scope commands — `init`, `alias ls|set|unset|
// who|import`, `inbox ls|nudge` and `done` — served by the Rust binary
// (rs/src/alias.rs, rs/src/inbox.rs), which writes through rs/src/scope.rs
// (ts/scope.ts's writers) and rs/src/yaml.rs's emitter. See
// tests/parity.test.ts for what a case compares; here the files under HOME
// and their modes are most of it. An alias's `added` and a nudge's
// `nudged_at` are `<now>` in both runs (runner.ts isoNow), and inbox files
// are aged with `ages` so `inbox nudge` measures the same waits.
//
// Usage errors and --help are answered natively by yargs.rs before a
// handler runs; the cases below include some. Files the YAML reader does
// not prove are handed back: the last section lists them. `inbox listen`
// has its cases in tests/parity/realtime.test.ts.
//
// yaml-stringify.ts holds a corpus of values; the test at the bottom checks
// that bun still writes each as yaml-stringify.json records, which is what the
// Rust's unit tests (`cargo test`) compare the emitter against.
import { describe, test, expect } from "../harness.ts";
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { HERE, WIN, all, answers, exits, modeIs, native, seps, has, parity, type Case, type InlineFixtures, type Outcome } from "./runner.ts";
import { bunWrites } from "./yaml-stringify.ts";

const noRequests = (o: Outcome) => expect(o.requests).toEqual([]);
const file = (path: string, text: string) => (o: Outcome) => expect(o.files[path] === undefined ? undefined : seps(o.files[path])).toBe(text);
const mode = (path: string, m: string) => modeIs(path, m);
const MIN = 60_000;

const SCOPE = "work/.slack-hub";
const REGISTRY = ".config/slack-hub/scopes";
const LOCAL_HEADER = "# Written by `slack alias set/unset`; wins over settings.yml. Safe to edit by hand.\n";
/** A scope as `slack init` leaves it, without its settings. */
const SCOPE_DIRS = { [`${SCOPE}/inbox/`]: "", [`${SCOPE}/archived/`]: "", [`${SCOPE}/outbox/`]: "", [`${SCOPE}/sent/`]: "" };
const ID_SETTINGS = ".config/slack-hub/settings.yml";
const IDS = { [ID_SETTINGS]: "identities:\n  deploy-bot: {kind: bot, env: DEPLOY_TOKEN}\n  alice: {kind: user, env: ALICE_TOKEN}\n" };

// ─────────────────────────────── init ───────────────────────────────

const INIT: Case[] = [
  {
    name: "init: a new scope in the working directory, registered",
    args: ["init"],
    check: all(exits(0), has("stdout", "created inbox/, archived/, outbox/, sent/, .gitignore, README.md, settings.yml"), mode(`${SCOPE}/settings.yml`, "600"), file(REGISTRY, "<tmp>/home/work/.slack-hub\n"), noRequests),
  },
  { name: "init: a directory, with prefix, channel and --as-bot", args: ["init", "lanes/design", "--prefix", "[design]", "--channel", "C00000001", "--as-bot"], check: has("stdout", "lanes/design/.slack-hub: created") },
  { name: "init: --no-as-bot, and --prefix=", args: ["init", "--no-as-bot", "--prefix=[x] y"] },
  { name: "init: settings that need quotes", args: ["init", "x", "--prefix", "yes", "--channel", "1700000000.000100"] },
  { name: "init: a prefix with a colon and a hash", args: ["init", "--prefix", "lane: #1 ", "--channel", "#general"] },
  { name: "init: an absolute directory", args: ["init", "{home}/abs/./dir/"] },
  { name: "init: the parent directory", args: ["init", ".."], check: has("stdout", "<tmp>/home/.slack-hub: created") },
  { name: "init: already set up", args: ["init"], files: { ...SCOPE_DIRS, [`${SCOPE}/.gitignore`]: "*\n", [`${SCOPE}/README.md`]: "mine\n", [`${SCOPE}/settings.yml`]: "prefix: x\n", [REGISTRY]: "{home}/work/.slack-hub\n" }, check: has("stdout", "already set up") },
  { name: "init: completes a scope, keeps what is there", args: ["init", "--prefix", "[new]"], files: { [`${SCOPE}/settings.yml`]: "prefix: \"[old]\"\n", [`${SCOPE}/inbox/`]: "", [`${SCOPE}/outbox`]: "a file" }, check: has("stdout", "created archived/, sent/, .gitignore, README.md") },
  { name: "init: a legacy .slack-term/ is used", args: ["init"], files: { "work/.slack-term/settings.yml": "x: 1\n" }, check: has("stdout", ".slack-term: created") },
  {
    name: "init: the registry, rewritten without its comments",
    args: ["init"], files: { [REGISTRY]: "# scopes\n  /a/.slack-hub  \n\n/b/.slack-hub\n/a/.slack-hub\n# end" },
    check: file(REGISTRY, "/a/.slack-hub\n/b/.slack-hub\n/a/.slack-hub\n<tmp>/home/work/.slack-hub\n"),
  },
  { name: "init: a registry that has it already is left alone", args: ["init", "w"], files: { [REGISTRY]: `# mine\n${WIN ? "{home}\\work\\w\\.slack-hub" : "{home}/work/w/.slack-hub"}\n` }, check: file(REGISTRY, "# mine\n<tmp>/home/work/w/.slack-hub\n") },
  { name: "init: SLACK_HUB_HOME holds the registry", args: ["init"], env: { SLACK_HUB_HOME: "{home}/hub" }, check: file("hub/scopes", "<tmp>/home/work/.slack-hub\n") },
  // On Windows bun's mkdirSync(".", { recursive: true }) throws EEXIST: the
  // scope is made, and the registry beside it is not.
  { name: "init: SLACK_HUB_HOME empty: the registry in the working directory", args: ["init"], env: { SLACK_HUB_HOME: "" }, check: WIN ? all(exits(1), has("stderr", "EEXIST: file already exists, mkdir '.'")) : file("work/scopes", "<tmp>/home/work/.slack-hub\n") },
  { name: "init: the global scope itself is not registered", args: ["init"], env: { SLACK_HUB_HOME: WIN ? "{home}\\work\\.slack-hub" : "{home}/work/.slack-hub" }, check: (o) => expect(o.files["work/.slack-hub/scopes"]).toBeUndefined() },
  { name: "init: a stale lock on the registry is taken over", args: ["init"], files: { [`${REGISTRY}.lock`]: "" }, ages: { [`${REGISTRY}.lock`]: 60_000 }, check: all(exits(0), (o) => expect(o.files[`${REGISTRY}.lock`]).toBeUndefined()) },
  { name: "init: a held lock on the registry, after 5 s", args: ["init"], files: { [`${REGISTRY}.lock`]: "" }, check: all(exits(1), has("stderr", "scopes.lock is held by another writer")) },
  { name: "init: .slack-hub is a file", args: ["init"], files: { [SCOPE]: "x" }, check: all(exits(1), has("stderr", "EEXIST: file already exists, mkdir '<tmp>/home/work/.slack-hub'")) },
  { name: "init: the directory is a file", args: ["init", "f"], files: { "work/f": "x" }, check: all(exits(1), has("stderr", "ENOTDIR: not a directory, mkdir")) },
  { name: "init: -w and --as-user", args: ["init", "-w", "acme", "--as-user"], env: { SLACK_TOKEN: null }, files: { ".config/slack-cli/profiles.json": JSON.stringify({ profiles: { acme: { token: "xoxp-acme", team: "Acme" } } }) } },
  { name: "init: no token", args: ["init"], env: { SLACK_TOKEN: null }, check: all(exits(1), has("stderr", "No Slack token found")) },
  { name: "init: @bot turns --as-bot on", args: ["@deploy-bot", "init", "--no-as-bot"], env: { DEPLOY_TOKEN: "xoxb-deploy" }, files: IDS, check: has("stdout", "created") },
  { name: "init: @bot without --as-bot", args: ["@deploy-bot", "init"], env: { DEPLOY_TOKEN: "xoxb-deploy" }, files: IDS },
  { name: "init: --asBot", args: ["init", "--asBot"], check: has("stdout", "created") },
  { name: "init: an empty --prefix is none", args: ["init", "--prefix", "", "--channel="] },
  { name: "init: --prefix twice is a list", args: ["init", "--prefix", "a", "--prefix", "b"] },
  { name: "init: two directories", args: ["init", "a", "b"], check: all(exits(1), has("stderr", "Unknown argument: b")) },
  { name: "init --help", args: ["init", "--help"], check: exits(0) },
  { name: "init: @user with --as-bot", args: ["@alice", "init", "--as-bot"], env: { ALICE_TOKEN: "xoxp-alice" }, files: IDS, check: all(exits(2), has("stderr", "is a user identity")) },
  { name: "init: a settings.yml the middleware cannot read", args: ["init"], files: { [`${ID_SETTINGS}/`]: "" }, check: all(exits(1), has("stderr", "EISDIR")) },
];

// ─────────────────────────────── alias ls ───────────────────────────────

const SUBS_YML = `# team settings
prefix: "[lane]"
subscriptions:
  board:
    channel: C00000001
    thread_ts: "1700000000.000100"
    note: the board
  shared:
    channel: C00000002
  "10":
    channel: C00000003
    added: 2026-01-02T03:04:05.678Z
`;
const SUBS_LOCAL = `${LOCAL_HEADER}subscriptions:
  shared:
    channel: C00000009
    thread_ts: "1700000000.000900"
  a_1:
    channel: D00000001
    note: "tab\\tnote"
  b-2:
    channel: C00000004
`;
const ALIASES = { [`${SCOPE}/settings.yml`]: SUBS_YML, [`${SCOPE}/settings.local.yml`]: SUBS_LOCAL };

const ALIAS_LS: Case[] = [
  { name: "alias ls: no scope anywhere", args: ["alias", "ls"], check: all(exits(0), has("stderr", "no .slack-hub/ above here")) },
  { name: "alias ls: an empty scope", args: ["alias", "ls"], files: { [`${SCOPE}/`]: "" }, check: has("stderr", "no aliases in <tmp>/home/work/.slack-hub") },
  { name: "alias ls: both files, merged and sorted", args: ["alias", "ls"], files: ALIASES, check: has("stdout", "a_1\tD00000001\t-\tsettings.local.yml\ttab\tnote") },
  { name: "alias list --json", args: ["alias", "list", "--json"], files: ALIASES },
  { name: "alias ls --json: none", args: ["alias", "ls", "--json"], check: all(exits(0), has("stdout", "[]")) },
  { name: "alias ls: a restricted scope ignores settings.local.yml", args: ["alias", "ls"], files: { ...ALIASES, [`${SCOPE}/settings.yml`]: `restrict_to_subscriptions: true\n${SUBS_YML}` } },
  { name: "alias ls: a parent's scope", args: ["alias", "ls"], files: { ".slack-hub/settings.yml": "subscriptions: {up: {channel: C00000001}}\n" } },
  { name: "alias ls: the global scope", args: ["alias", "ls", "--json"], files: { ".config/slack-hub/settings.local.yml": "subscriptions: {g: {channel: C00000001, thread_ts: '1700000000.000100'}}\n" } },
  { name: "alias ls: a settings.local.yml that is a directory", args: ["alias", "ls"], files: { [`${SCOPE}/settings.local.yml/`]: "" }, check: all(exits(1), has("stderr", "settings.local.yml: EISDIR")) },
  { name: "alias ls: no token", args: ["alias", "ls"], env: { SLACK_TOKEN: null }, check: exits(1) },
  { name: "alias: no subcommand", args: ["alias"], check: all(exits(1), has("stderr", "alias needs a subcommand: ls, set, unset, who, import")) },
  { name: "alias ls: an unknown option", args: ["alias", "ls", "--bogus"], check: all(exits(1), has("stderr", "Unknown argument: bogus")) },
];

// ─────────────────────────────── alias set ───────────────────────────────

const replies = (channel: string, ts: string) => `conversations.replies__channel=${channel}&limit=1&ts=${ts}`;
const SLACK: InlineFixtures = {
  "conversations.list": { ok: true, channels: [{ id: "C00000001", name: "general" }, { id: "C00000002", name: "random" }] },
  [replies("C00000001", "1700000000.000100")]: { ok: true, messages: [{ ts: "1700000000.000100", thread_ts: "1700000000.000100", reply_count: 2, text: "root" }] },
  [replies("C00000001", "1700000000.000200")]: { ok: true, messages: [{ ts: "1700000000.000100", text: "root" }, { ts: "1700000000.000200", thread_ts: "1700000000.000100", text: "a reply" }] },
  [replies("C00000001", "1700000000.000300")]: { ok: false, error: "thread_not_found" },
  [replies("C00000001", "1700000000.000400")]: { ok: false, error: "channel_not_found" },
  [replies("C00000001", "1700000000.000500")]: { ok: true, messages: [] },
};
const set = (target: string, ...rest: string[]): string[] => ["alias", "set", "board", target, ...rest];

const ALIAS_SET: Case[] = [
  { name: "alias set: a channel id, into the global scope", args: set("C00000001"), fixtures: SLACK, check: all(exits(0), has("stdout", "board → C00000001 -  [<tmp>/home/.config/slack-hub]"), noRequests) },
  { name: "alias set: #name", args: set("#random"), fixtures: SLACK, files: { [`${SCOPE}/`]: "" }, check: has("stdout", "board → C00000002 -") },
  { name: "alias set: #chan:<ts> of a root, with a note", args: set("#general:1700000000.000100", "--note", "the board: #1"), fixtures: SLACK, files: { [`${SCOPE}/`]: "" }, check: has("stdout", "board → C00000001 1700000000.000100  [") },
  { name: "alias set: a reply's permalink names its root", args: set("https://acme.slack.com/archives/C00000001/p1700000000000200"), fixtures: SLACK, files: { [`${SCOPE}/`]: "" }, check: has("stdout", "(1700000000.000200 is a reply: named its thread root)") },
  { name: "alias set: a permalink's thread_ts settles it", args: set("https://acme.slack.com/archives/C00000001/p1700000000000200?thread_ts=1700000000.000150&cid=C00000002"), fixtures: SLACK, files: { [`${SCOPE}/`]: "" }, check: (o) => expect(o.requests.map((r) => r.method)).toEqual([]) },
  { name: "alias set: a message nobody answered", args: set("C00000001:1700000000.000300"), fixtures: SLACK, files: { [`${SCOPE}/`]: "" }, check: all(exits(0), has("stdout", "board → C00000001 1700000000.000300  [")) },
  { name: "alias set: replies with no messages", args: set("#general:1700000000.000500"), fixtures: SLACK, files: { [`${SCOPE}/`]: "" } },
  { name: "alias set: an alias of a thread as the target", args: ["alias", "set", "copy", "board"], fixtures: SLACK, files: ALIASES, check: has("stdout", "copy → C00000001 1700000000.000100") },
  { name: "alias set: replacing one says what it was", args: set("#random"), fixtures: SLACK, files: ALIASES, check: has("stdout", "(was C00000001 1700000000.000100)") },
  { name: "alias set: the same place again", args: ["alias", "set", "b-2", "C00000004"], fixtures: SLACK, files: ALIASES, check: (o) => expect(seps(o.stdout)).toBe("b-2 → C00000004 -  [<tmp>/home/work/.slack-hub]\n") },
  { name: "alias set --shared: into settings.yml, its comments kept", args: set("#general:1700000000.000100", "--shared"), fixtures: SLACK, files: ALIASES },
  { name: "alias set --dir: another tree's scope", args: [...set("C00000002"), "--dir", "{home}/lane"], fixtures: SLACK, files: { "lane/.slack-hub/": "" }, check: has("stdout", "[<tmp>/home/lane/.slack-hub]") },
  { name: "alias set: a restricted scope refuses", args: set("C00000001"), fixtures: SLACK, files: { [`${SCOPE}/settings.yml`]: "restrict_to_subscriptions: true\n" }, check: all(exits(2), has("stderr", "is restricted (restrict_to_subscriptions in settings.yml)")) },
  { name: "alias set --shared: restricted, owned elsewhere", args: set("C00000001", "--shared"), fixtures: SLACK, files: { [`${SCOPE}/settings.yml`]: "restrict_to_subscriptions: true\nowner: /nowhere\n" }, check: all(exits(2), has("stderr", "is owned by /nowhere")) },
  { name: "alias set: an invalid name, after resolving", args: ["alias", "set", "Bad", "#random"], fixtures: SLACK, check: all(exits(1), has("stderr", 'invalid alias name "Bad"'), (o) => expect(o.requests.length).toBe(1)) },
  { name: "alias set: a channel Slack does not know", args: set("#nope"), fixtures: SLACK, check: exits(1) },
  { name: "alias set: Slack's error on the thread", args: set("#general:1700000000.000400"), fixtures: SLACK, check: all(exits(1), has("stderr", "channel_not_found")) },
  { name: "alias set: an ISO ts that is no date", args: set("#general:2026-13-01T00:00:00.000000"), fixtures: SLACK, check: all(exits(1), noRequests) },
  { name: "alias set: three words", args: ["alias", "set", "a", "b", "c"], fixtures: SLACK, check: all(exits(1), has("stderr", "Unknown argument: c")) },
  { name: "alias set: no target", args: ["alias", "set", "a"], fixtures: SLACK, check: all(exits(1), has("stderr", "Not enough non-option arguments")) },
  { name: "alias set: an empty --note is none", args: set("C00000001", "--note="), fixtures: SLACK, files: { [`${SCOPE}/`]: "" } },
  { name: "alias set: a permalink without a ts but a thread_ts", args: set("https://app.slack.com/client/T00000001/C00000001?thread_ts=1700000000.000100"), fixtures: SLACK, check: all(exits(1), has("stderr", "--to needs a message permalink")) },
];

// ─────────────────────────────── alias unset ───────────────────────────────

const LOCAL_MORE = `# my own header
prefix: [lane]
nudge_after_min: 1.5
identities:
  n: {kind: bot, env: N_TOKEN}
subscriptions:
  keep:
    channel: C00000001
    added: 2026-01-02T03:04:05.678Z
    note: "a: b # c"
  gone:
    channel: C00000002
    thread_ts: "1700000000.000100"
  "7":
    channel: C00000003
`;

const ALIAS_UNSET: Case[] = [
  { name: "alias unset: from settings.local.yml", args: ["alias", "unset", "b-2"], files: ALIASES, check: all(exits(0), has("stdout", "b-2 removed  [<tmp>/home/work/.slack-hub]"), mode(`${SCOPE}/settings.local.yml`, "600")) },
  { name: "alias rm: the rest of the file is written back", args: ["alias", "rm", "gone"], files: { [`${SCOPE}/settings.local.yml`]: LOCAL_MORE }, check: has("stdout", "gone removed") },
  { name: "alias unset: the last one", args: ["alias", "unset", "only"], files: { [`${SCOPE}/settings.local.yml`]: "subscriptions:\n  only: {channel: C00000001}\n" }, check: file(`${SCOPE}/settings.local.yml`, `${LOCAL_HEADER}{}\n`) },
  { name: "alias unset: the last one, beside other keys", args: ["alias", "unset", "only"], files: { [`${SCOPE}/settings.local.yml`]: "as_bot: true\nsubscriptions:\n  only: {channel: C00000001}\n" } },
  { name: "alias unset: not there", args: ["alias", "unset", "nope"], files: ALIASES, check: all(exits(2), has("stderr", 'no alias "nope" in')) },
  { name: "alias unset: an invalid name is not there", args: ["alias", "unset", "Bad"], check: exits(2) },
  { name: "alias unset: in settings.yml, without --shared", args: ["alias", "unset", "board"], files: ALIASES, check: all(exits(2), has("stderr", '"board" is defined in <tmp>/home/work/.slack-hub/settings.yml')) },
  { name: "alias unset --shared: from settings.yml, its comments kept", args: ["alias", "unset", "board", "--shared"], files: ALIASES, check: has("stdout", "board removed") },
  { name: "alias unset --shared: settings.yml as init wrote it", args: ["alias", "unset", "x", "--shared"], files: { [`${SCOPE}/settings.yml`]: `# a\n#\n# b\n\nprefix: "[p]"\n\n# mid\nsubscriptions:\n  x:\n    channel: C00000001\n` } },
  { name: "alias unset --shared: the local one goes first", args: ["alias", "unset", "shared", "--shared"], files: ALIASES },
  { name: "alias unset --shared: restricted, no owner", args: ["alias", "unset", "board", "--shared"], files: { [`${SCOPE}/settings.yml`]: `restrict_to_subscriptions: true\n${SUBS_YML}` }, check: all(exits(2), has("stderr", "names no `owner` in settings.yml")) },
  { name: "alias unset --shared: restricted, owned from here", args: ["alias", "unset", "board", "--shared"], files: { [`${SCOPE}/settings.yml`]: `restrict_to_subscriptions: true\nowner: ~/work\n${SUBS_YML}` }, check: exits(0) },
  { name: "alias unset --shared: restricted, owned elsewhere", args: ["alias", "unset", "board", "--shared"], files: { [`${SCOPE}/settings.yml`]: `restrict_to_subscriptions: true\nowner: ~/elsewhere\n${SUBS_YML}`, "elsewhere/": "" }, check: all(exits(2), has("stderr", "is owned by ~/elsewhere")) },
  { name: "alias unset --dir: another tree's scope", args: ["alias", "unset", "x", "--dir", "../lane/sub"], files: { "lane/.slack-hub/settings.local.yml": "subscriptions:\n  x: {channel: C00000001}\n  y: {channel: C00000002}\n", "lane/sub/": "" }, check: has("stdout", "x removed  [<tmp>/home/lane/.slack-hub]") },
  { name: "alias unset: a held lock, after 5 s", args: ["alias", "unset", "b-2"], files: { ...ALIASES, [`${SCOPE}/settings.local.yml.lock`]: "" }, check: all(exits(1), has("stderr", "settings.local.yml.lock is held by another writer")) },
];

// ─────────────────────────────── alias who ───────────────────────────────

const WHO_FILES = {
  [REGISTRY]: "{home}/a/.slack-hub\n{home}/gone/.slack-hub\n{home}/b/.slack-term\n",
  "a/.slack-hub/settings.yml": "subscriptions:\n  thread: {channel: C00000001, thread_ts: '1700000000.000100'}\n  other: {channel: C00000001, thread_ts: '1700000000.000200'}\n",
  "b/.slack-term/settings.local.yml": "subscriptions:\n  all-of-it: {channel: C00000001}\n",
  ".config/slack-hub/settings.yml": "subscriptions:\n  global: {channel: C00000001, thread_ts: '1700000000.000100'}\n",
};

const ALIAS_WHO: Case[] = [
  { name: "alias who: every scope that takes the thread", args: ["alias", "who", "C00000001", "1700000000.000100"], files: WHO_FILES, check: all(exits(0), has("stdout", "<tmp>/home/a\tthread")) },
  { name: "alias who --json", args: ["alias", "who", "C00000001", "1700000000.000100", "--json"], files: WHO_FILES },
  { name: "alias who: a channel-only subscription", args: ["alias", "who", "C00000001", "1700000000.000999"], files: WHO_FILES },
  { name: "alias who: nobody", args: ["alias", "who", "C00000002", "1700000000.000100"], files: WHO_FILES, check: exits(2) },
  { name: "alias who --json: nobody", args: ["alias", "who", "C00000002", "1", "--json"], check: all(exits(2), has("stdout", "[]")) },
];

// ─────────────────────────────── alias import ───────────────────────────────

const TSV = "# thread\tlane\n1700000000.000100\tdesign\n\n1700000000.000200\tops\r\n  1700000000.000300\tdesign  \nnot-a-ts\tdesign\n1700000000.000400\tnobody\n1700000000.000500\n1700000000.000600\tnobody\n";

const ALIAS_IMPORT: Case[] = [
  {
    name: "alias import: lanes made and subscribed",
    args: ["alias", "import", "allow.tsv", "--channel", "D00000001", "--lane-dir", "design={home}/lanes/design", "--lane-dir", "ops=ops"],
    files: { "work/allow.tsv": TSV },
    check: all(exits(0), has("stdout", "imported 3 subscription(s)"), has("stderr", 'skipped 2 line(s) for lane "nobody"'), has("stderr", 'skipped 1 line(s) for lane "design"')),
  },
  {
    name: "alias import: into a settings.yml with comments and subscriptions",
    args: ["alias", "import", "{home}/allow.tsv", "--channel=C00000001", "--lane-dir=x=."],
    files: { "allow.tsv": "1700000000.000100\tx\n1700000000.000100\tx\n", ...SCOPE_DIRS, [`${SCOPE}/settings.yml`]: "# mine\n\n# more\nchannel: C00000009\nsubscriptions:\n  board: {channel: C00000002}\n" },
  },
  { name: "alias import: a lane given twice takes the later dir", args: ["alias", "import", "t.tsv", "--channel", "C1", "--lane-dir", "x=a", "--lane-dir", "x=b"], files: { "work/t.tsv": "1700000000.000100\tx\n" } },
  { name: "alias import: an empty lane dir", args: ["alias", "import", "t.tsv", "--channel", "C1", "--lane-dir", "x="], files: { "work/t.tsv": "1700000000.000100\tx\n" }, check: has("stderr", "skipped 1 line(s)") },
  { name: "alias import: nothing to import", args: ["alias", "import", "t.tsv", "--channel", "C1", "--lane-dir", "x=a"], files: { "work/t.tsv": "" }, check: has("stdout", "imported 0") },
  { name: "alias import: --lane-dir takes the words after it", args: ["alias", "import", "t.tsv", "--channel", "C1", "--lane-dir", "x=a", "y=b"], files: { "work/t.tsv": "1700000000.000100\tx\n1700000000.000200\ty\n" }, check: has("stdout", "imported 2") },
  { name: "alias import: the tsv taken by --lane-dir", args: ["alias", "import", "--channel", "C1", "--lane-dir", "x=a", "t.tsv"], check: all(exits(1), has("stderr", "Not enough non-option arguments")) },
  { name: "alias import: no --channel", args: ["alias", "import", "t.tsv", "--lane-dir", "x=a"], check: all(exits(1), has("stderr", "Missing required argument: channel")) },
  { name: "alias import: an empty --channel", args: ["alias", "import", "t.tsv", "--channel", "", "--lane-dir", "x=a"], files: { "work/t.tsv": "1700000000.000100\tx\n" } },
  { name: "alias import: an empty --lane-dir", args: ["alias", "import", "t.tsv", "--channel", "C1", "--lane-dir", ""], check: all(exits(2), has("stderr", "Error: --lane-dir : want <lane>=<dir>")) },
  { name: "alias import: a --lane-dir without =", args: ["alias", "import", "t.tsv", "--channel", "C1", "--lane-dir", "x=a", "--lane-dir", "=b"], check: all(exits(2), has("stderr", "Error: --lane-dir =b: want <lane>=<dir>")) },
  { name: "alias import: no such file", args: ["alias", "import", "missing.tsv", "--channel", "C1", "--lane-dir", "x=a"], check: all(exits(1), has("stderr", "ENOENT: no such file or directory, open 'missing.tsv'")) },
  { name: "alias import: the file is a directory", args: ["alias", "import", "d", "--channel", "C1", "--lane-dir", "x=a"], files: { "work/d/": "" }, check: has("stderr", "EISDIR") },
  {
    name: "alias import: a restricted lane without an owner",
    args: ["alias", "import", "t.tsv", "--channel", "C1", "--lane-dir", "x=a", "--lane-dir", "r=r"],
    files: { "work/t.tsv": "1700000000.000100\tx\n1700000000.000200\tr\n1700000000.000300\tx\n", "work/r/.slack-hub/settings.yml": "restrict_to_subscriptions: true\n" },
    check: all(exits(1), has("stderr", "names no `owner`"), (o) => expect(o.stdout).toBe("")),
  },
];

// ─────────────────────────────── inbox and done ───────────────────────────────

const entry = (ts: string, extra: Record<string, unknown> = {}): string => Bun.YAML.stringify({
  ts, channel: "C00000001", channel_name: "general", user: "U00000001", user_name: "alice", text: `message ${ts}`,
  permalink: `https://acme.slack.com/archives/C00000001/p${ts.replace(".", "")}`, alias: "board", received_at: "2026-01-02T03:04:05.678Z", ...extra,
}, null, 2) + "\n";
const INBOX = `${SCOPE}/inbox`;
const inboxFile = (ts: string) => `${INBOX}/C00000001-${ts}.yml`;
const ENTRIES = {
  ...SCOPE_DIRS,
  [inboxFile("1700000000.000300")]: entry("1700000000.000300", { text: "multi\nline\twith \\ backslash", files: 2, thread_ts: "1700000000.000100" }),
  [inboxFile("1700000000.000100")]: entry("1700000000.000100", { user_name: undefined }),
  [`${INBOX}/a-first-by-name.yml`]: entry("1700000000.000200", { user_name: null, alias: ["x", null, 1], files: 0 }),
  [`${INBOX}/no-text.yml`]: "ts: \"1700000000.000400\"\nchannel: C00000001\n",
  [`${INBOX}/list.yml`]: "- a\n- b\n",
  [`${INBOX}/notes.txt`]: "not yaml: [",
  [`${INBOX}/dir.yml/`]: "",
};

const INBOX_LS: Case[] = [
  { name: "inbox ls: no inbox", args: ["inbox", "ls"], check: all(exits(0), (o) => expect(o.stdout + o.stderr).toBe("")) },
  { name: "inbox ls: entries by ts, others skipped", args: ["inbox", "ls"], files: ENTRIES, check: has("stdout", "multi\\nline\\twith \\\\ backslash\t[files: 2]") },
  { name: "inbox list --json", args: ["inbox", "list", "--json"], files: ENTRIES },
  { name: "inbox ls: inbox/ is a file", args: ["inbox", "ls"], files: { [`${SCOPE}/inbox`]: "x" }, check: exits(0) },
  { name: "inbox: no subcommand", args: ["inbox"], check: all(exits(1), has("stderr", "inbox needs a subcommand: ls, listen, nudge")) },
  { name: "inbox ls --help", args: ["inbox", "ls", "--help"], check: exits(0) },
  { name: "inbox ls: a parent's scope", args: ["inbox", "ls", "--json"], files: { [".slack-hub/inbox/C1-1.yml"]: "ts: '1'\nchannel: C1\ntext: hi\nfile: shadowed\n2: two\n" } },
];

const OLD = 45.25 * MIN;
const NUDGE_FILES = {
  ...ENTRIES,
  [inboxFile("1700000000.000500")]: entry("1700000000.000500", { nudged_at: "2026-01-02T03:04:05.678Z" }),
  [inboxFile("1700000000.000600")]: entry("1700000000.000600", { permalink: undefined }),
};
const NUDGE_AGES = { [inboxFile("1700000000.000300")]: OLD, [inboxFile("1700000000.000100")]: 5.25 * MIN, [`${INBOX}/a-first-by-name.yml`]: 90.25 * MIN, [inboxFile("1700000000.000500")]: 31.25 * MIN, [inboxFile("1700000000.000600")]: 600.25 * MIN };
const NUDGED_ONLY = { ...SCOPE_DIRS, [inboxFile("1700000000.000500")]: entry("1700000000.000500", { nudged_at: "2026-01-02T03:04:05.678Z" }) };

const EYES_FILES = {
  ...SCOPE_DIRS,
  [inboxFile("1700000000.000100")]: entry("1700000000.000100"),
  [inboxFile("1700000000.000200")]: entry("1700000000.000200", { nudged_at: "2026-01-02T03:04:05.678Z" }),
  [inboxFile("1700000000.000300")]: entry("1700000000.000300", { channel: "D00000001", nudged_at: "" }),
  [inboxFile("1700000000.000400")]: entry("1700000000.000400"),
};
const EYES_AGES = { [inboxFile("1700000000.000100")]: OLD, [inboxFile("1700000000.000200")]: OLD, [inboxFile("1700000000.000300")]: 50.25 * MIN, [inboxFile("1700000000.000400")]: 2.25 * MIN };
const reacted = (n: number) => (o: Outcome) => expect(o.requests.filter((r) => r.method === "reactions.add").length).toBe(n);
const eyes = (fixtures: InlineFixtures, extra: Partial<Case> = {}): Partial<Case> => ({ files: EYES_FILES, ages: EYES_AGES, fixtures, ...extra });

const INBOX_NUDGE: Case[] = [
  { name: "inbox nudge --eyes: 👀 on what waits, and nudged_at recorded", args: ["inbox", "nudge", "--eyes"], ...eyes({ "reactions.add": { ok: true } }), check: all(exits(1), reacted(2), has("stdout", "1700000000.000100\t45 min\thttps://acme.slack.com/archives/C00000001/p1700000000000100\t👀")) },
  { name: "inbox nudge --eyes --json", args: ["inbox", "nudge", "--eyes", "--json"], ...eyes({ "reactions.add": { ok: true } }), check: has("stdout", '"nudged_at":"<now>"') },
  { name: "inbox nudge --eyes: already_reacted counts as done", args: ["inbox", "nudge", "--eyes"], ...eyes({ "reactions.add": { __sequence: [{ ok: false, error: "already_reacted" }, { ok: true }] } }), check: reacted(2) },
  {
    name: "inbox nudge --eyes: what Slack refuses is said, and not recorded", args: ["inbox", "nudge", "--eyes"],
    ...eyes({ "reactions.add": { __sequence: [{ ok: false, error: "missing_scope" }, { ok: false, error: "not_in_channel" }] } }),
    check: all(exits(1), has("stderr", "⚠ C00000001:1700000000.000100: could not add 👀: Error: token lacks the reactions:write scope"), has("stderr", "Slack error on reactions.add: not_in_channel")),
  },
  { name: "inbox nudge --eyes: channel_not_found", args: ["inbox", "nudge", "--eyes", "--json"], ...eyes({ "reactions.add": { ok: false, error: "channel_not_found" } }), check: has("stderr", "Error: channel not found — check the target.") },
  { name: "inbox nudge --eyes: the user's session, with its cookie", args: ["inbox", "nudge", "--eyes"], ...eyes({ "reactions.add": { ok: true } }, { env: { SLACK_TOKEN: "xoxc-session", SLACK_COOKIE: "xoxd-session" } }), check: all((o) => expect(o.requests[0]?.auth).toBe("Bearer xoxc-session"), (o) => expect(o.requests[0]?.cookie).toContain("xoxd-session")) },
  { name: "inbox nudge --eyes --as-bot: the bot token, no cookie", args: ["inbox", "nudge", "--eyes", "--as-bot"], ...eyes({ "reactions.add": { ok: true } }, { env: { SLACK_BOT_TOKEN: "xoxb-bot", SLACK_COOKIE: "xoxd-session" } }), check: all((o) => expect(o.requests[0]?.auth).toBe("Bearer xoxb-bot"), (o) => expect(o.requests[0]?.cookie).toBeNull()) },
  { name: "inbox nudge --eyes: settings' as_bot", args: ["inbox", "nudge", "--eyes"], ...eyes({ "reactions.add": { ok: true } }, { env: { SLACK_BOT_TOKEN: "xoxb-bot" }, files: { ...EYES_FILES, [`${SCOPE}/settings.yml`]: "as_bot: true\nnudge_after_min: 40\n" } }), check: all(reacted(2), (o) => expect(o.requests[0]?.auth).toBe("Bearer xoxb-bot")) },
  { name: "inbox nudge --eyes: @bot with --no-as-bot", args: ["@deploy-bot", "inbox", "nudge", "--eyes", "--no-as-bot"], ...eyes({ "reactions.add": { ok: true } }, { env: { DEPLOY_TOKEN: "xoxb-deploy" }, files: { ...IDS, ...EYES_FILES } }), check: (o) => expect(o.requests[0]?.auth).toBe("Bearer xoxb-deploy") },
  { name: "inbox nudge: nothing waiting", args: ["inbox", "nudge"], files: ENTRIES, check: all(exits(0), (o) => expect(o.stdout).toBe("")) },
  { name: "inbox nudge: what waited 30 min", args: ["inbox", "nudge"], files: NUDGE_FILES, ages: NUDGE_AGES, check: all(exits(1), has("stdout", "1700000000.000300\t45 min\thttps://acme.slack.com/archives/C00000001/p1700000000000300\n")) },
  { name: "inbox nudge --json", args: ["inbox", "nudge", "--json"], files: NUDGE_FILES, ages: NUDGE_AGES, check: has("stdout", '"waiting_min":600') },
  { name: "inbox nudge: settings' nudge_after_min", args: ["inbox", "nudge"], files: { ...NUDGE_FILES, [`${SCOPE}/settings.local.yml`]: "nudge_after_min: 60\n" }, ages: NUDGE_AGES },
  { name: "inbox nudge: a fractional nudge_after_min", args: ["inbox", "nudge", "--json"], files: { ...NUDGE_FILES, [`${SCOPE}/settings.yml`]: "nudge_after_min: 5.2\n" }, ages: NUDGE_AGES },
  { name: "inbox nudge --eyes: all already nudged", args: ["inbox", "nudge", "--eyes"], files: NUDGED_ONLY, ages: { [inboxFile("1700000000.000500")]: OLD }, check: all(exits(1), has("stdout", "\t👀"), noRequests) },
  { name: "inbox nudge --eyes: nothing waiting", args: ["inbox", "nudge", "--eyes", "--json"], files: ENTRIES, check: all(exits(0), has("stdout", "[]")) },
  { name: "inbox nudge --eyes: as_bot without a bot token", args: ["inbox", "nudge", "--eyes"], files: { ...NUDGED_ONLY, [`${SCOPE}/settings.yml`]: "as_bot: true\n" }, check: all(exits(1), has("stderr", "Error: as_bot needs a bot token (SLACK_BOT_TOKEN)")) },
  { name: "inbox nudge --eyes --no-as-bot: the user's token", args: ["inbox", "nudge", "--eyes", "--no-as-bot"], files: { ...NUDGED_ONLY, [`${SCOPE}/settings.yml`]: "as_bot: true\n" }, ages: { [inboxFile("1700000000.000500")]: OLD }, check: exits(1) },
  { name: "inbox nudge --eyes --as-bot with a bot token", args: ["inbox", "nudge", "--eyes", "--as-bot"], env: { SLACK_BOT_TOKEN: "xoxb-bot" }, files: NUDGED_ONLY, ages: { [inboxFile("1700000000.000500")]: OLD }, check: exits(1) },
  { name: "inbox nudge --eyes: @bot turns --no-as-bot into the bot", args: ["@deploy-bot", "inbox", "nudge", "--eyes", "--no-as-bot"], env: { DEPLOY_TOKEN: "xoxb-deploy" }, files: { ...IDS, ...NUDGED_ONLY }, ages: { [inboxFile("1700000000.000500")]: OLD }, check: all(exits(1), has("stdout", "👀")) },
  { name: "inbox nudge: refused with SLACK_BOT_TOKEN exported", args: ["inbox", "nudge"], env: { SLACK_TOKEN: null, SLACK_BOT_TOKEN: "xoxb-exported" }, files: { ".config/slack-cli/profiles.json": JSON.stringify({ profiles: { other: { token: "xoxp-other", team: "Other" } } }), ".slack-cli/workspace": "other" }, check: all(exits(2), has("stderr", "refusing to act as YOU")) },
  { name: "inbox nudge: refused inside an agent with two identities", args: ["inbox", "nudge"], env: { CLAUDECODE: "1" }, files: IDS, check: exits(2) },
];

const DONE: Case[] = [
  {
    name: "done: by ts, by file name, by name without .yml, by path",
    args: ["done", "1700000000.000300", "a-first-by-name.yml", "C00000001-1700000000.000100", "{home}/work/.slack-hub/inbox/no-text.yml", "nope", "1700000000.000999"],
    files: ENTRIES, check: all(exits(2), has("stdout", "archived <tmp>/home/work/.slack-hub/archived/C00000001-1700000000.000300.yml"), has("stderr", "not in <tmp>/home/work/.slack-hub/inbox: nope")),
  },
  { name: "done: by the end of its path", args: ["done", "inbox/C00000001-1700000000.000100.yml", "x/C00000001-1700000000.000300"], files: ENTRIES, check: exits(2) },
  { name: "done: twice the same", args: ["done", "1700000000.000100", "1700000000.000100"], files: ENTRIES, check: exits(2) },
  { name: "done: no archived/", args: ["done", "1700000000.000100"], files: { [inboxFile("1700000000.000100")]: entry("1700000000.000100") }, check: all(exits(1), has("stderr", "ENOENT: no such file or directory, rename '")) },
  { name: "done: no ref", args: ["done"], check: all(exits(1), has("stderr", "Not enough non-option arguments")) },
  { name: "done: refs that look like numbers stay strings", args: ["done", "1700000000.000300", "0x10", "--", "1700000000.000100"], files: ENTRIES, check: exits(2) },
  { name: "done: an empty inbox", args: ["done", "x"], check: all(exits(2), has("stderr", "not in <tmp>/home/.config/slack-hub/inbox: x")) },
];

parity("parity: init", INIT);
parity("parity: alias ls", ALIAS_LS);
parity("parity: alias set", ALIAS_SET);
parity("parity: alias unset", ALIAS_UNSET);
parity("parity: alias who", ALIAS_WHO);
parity("parity: alias import", ALIAS_IMPORT);
parity("parity: inbox ls", INBOX_LS);
parity("parity: inbox nudge", INBOX_NUDGE);
parity("parity: done", DONE);

// ─────────────────────── what used to be handed back ───────────────────────

// Files bun reads with its own YAML parser (anchors, tags, broken files), a
// registry that is a directory, subscriptions written as a list: the binary
// answers these as the TypeScript does.
const FORMERLY_HANDED_BACK: Case[] = [
  { name: "alias set: subscriptions that are a list", args: ["alias", "set", "board", "C00000001"], files: { [`${SCOPE}/settings.local.yml`]: "subscriptions: [{channel: C1}]\n" }, fixtures: SLACK },
  { name: "alias set: an index of subscriptions that are a list", args: ["alias", "set", "0", "C00000001"], files: { [`${SCOPE}/settings.local.yml`]: "subscriptions: [{channel: C1}, {channel: C2}]\n" }, fixtures: SLACK },
  { name: "alias set: one past a list's end", args: ["alias", "set", "3", "C00000001"], files: { [`${SCOPE}/settings.local.yml`]: "subscriptions: [{channel: C1}]\n" }, fixtures: SLACK },
  { name: "alias ls: settings.yml with an anchor and an alias", args: ["alias", "ls"], files: { [`${SCOPE}/settings.yml`]: "a: &x {channel: C00000001}\nsubscriptions:\n  b: *x\n  c:\n    <<: *x\n    thread_ts: \"1700000000.000100\"\n" } },
  { name: "alias ls: settings.yml bun fails on", args: ["alias", "ls"], files: { [`${SCOPE}/settings.yml`]: "a: b: c\n" }, check: all(exits(1), has("stderr", "settings.yml: YAML Parse error: Unexpected token")) },
  { name: "alias unset: settings.local.yml bun fails on", args: ["alias", "unset", "x"], files: { [`${SCOPE}/settings.local.yml`]: "a: [b\n" }, check: exits(1) },
  { name: "init: the registry is a directory", args: ["init"], files: { [`${REGISTRY}/`]: "" }, mask: [/scopes\.tmp-\d+-\d+/g], check: all(exits(1), has("stderr", WIN ? "EPERM" : "EISDIR")) },
  { name: "inbox ls: an inbox file with a tag", args: ["inbox", "ls"], files: { [inboxFile("1")]: "ts: !!str 1\nchannel: C\ntext: x\n" } },
  { name: "inbox ls: an inbox file bun fails on is skipped", args: ["inbox", "ls"], files: { [inboxFile("1")]: "ts: '1\n", [inboxFile("2")]: entry("1700000000.000100") } },
  { name: "inbox ls: several documents", args: ["inbox", "ls", "--json"], files: { [inboxFile("1")]: "ts: '1'\nchannel: C\ntext: x\n---\nb: 2\n" } },
  { name: "done: an inbox file bun fails on", args: ["done", "1700000000.000100"], files: { [inboxFile("1700000000.000100")]: entry("1700000000.000100"), [inboxFile("2")]: "a: [b\n" } },
  { name: "alias unset: subscriptions that are a list", args: ["alias", "unset", "0"], files: { [`${SCOPE}/settings.local.yml`]: "subscriptions: [{channel: C1}]\n" } },
  { name: "alias unset: one of a list's two", args: ["alias", "unset", "1"], files: { [`${SCOPE}/settings.local.yml`]: "subscriptions: [{channel: C1}, {channel: C2}]\n" } },
  // inbox listen reads inbox/ as inbox ls does (more in realtime.test.ts).
  { name: "inbox listen: an inbox file bun fails on is skipped", args: ["inbox", "listen", "--timeout", "0"], files: { [inboxFile("1")]: "ts: '1\n", [inboxFile("1700000000.000100")]: entry("1700000000.000100"), [inboxFile("2")]: "ts: !!str 2\nchannel: C\ntext: x\n" } },
  { name: "inbox listen: --thread twice lets nothing by", args: ["inbox", "listen", "--timeout", "0", "--thread", "1700000000.000100", "--thread", "x"], files: { [inboxFile("1700000000.000100")]: entry("1700000000.000100") }, check: (o) => expect(o.stdout).toBe("") },
];

parity("parity: scope commands the binary used to hand back", FORMERLY_HANDED_BACK);

// The binary's own answers, where the TypeScript would go on with an option
// given twice as an array, or (inbox files whose ts are not numbers) sort by
// a comparator that is no order in JavaScriptCore's own way.
native("native: scope commands", [
  { name: "alias set: --note twice", args: ["alias", "set", "board", "C00000001", "--note", "a", "--note", "b"], expect: answers({ stderr: "Error: --note was given more than once\n", exit: 1 }) },
  { name: "alias import: --channel twice", args: ["alias", "import", "t.tsv", "--channel", "C1", "--channel", "C2", "--lane-dir", "x=a"], expect: answers({ stderr: "Error: --channel was given more than once\n", exit: 1 }) },
  {
    name: "inbox ls: ts that are not numbers come last, by name", args: ["inbox", "ls"],
    files: { [inboxFile("1")]: "ts: b\nchannel: C\ntext: x\n", [inboxFile("2")]: entry("1700000000.000200"), [inboxFile("3")]: "ts: a\nchannel: C\ntext: y\n", [inboxFile("4")]: entry("1700000000.000100") },
    expect: (o) => expect(o.stdout.split("\n").map((l) => l.split("\t")[0])).toEqual(["1700000000.000100", "1700000000.000200", "b", "a", ""]),
  },
  {
    // bun writes a list the file names twice once, with an anchor and an alias.
    name: "alias set: a settings.local.yml with an alias is written out in full", args: ["alias", "set", "board", "C00000001"], fixtures: SLACK,
    files: { [`${SCOPE}/settings.local.yml`]: "x: &l [1]\ny: *l\n" },
    expect: (o) => expect(o.files[`${SCOPE}/settings.local.yml`]).toContain("x: \n  - 1\n\"y\": \n  - 1\nsubscriptions: \n  board: \n    channel: C00000001\n"),
  },
]);

// ─────────────────────────────── the YAML corpus ───────────────────────────────

describe("YAML.stringify corpus", () => {
  test("bun writes each value as yaml-stringify.json records", { timeout: 60_000 }, () => {
    const file = join(HERE, "yaml-stringify.json");
    const records = bunWrites();
    if (process.env.PARITY_WRITE_YAML === "1") writeFileSync(file, JSON.stringify({ cases: records }, null, 1) + "\n");
    expect(JSON.parse(readFileSync(file, "utf8")).cases).toEqual(JSON.parse(JSON.stringify(records)));
  });
});
