// Parity: what runs before every command handler (ts/cli.ts main()), against
// the Rust's rs/src/middleware.rs and the modules behind it.
//
//   - the .env files bun loads from the working directory, and ts/cli.ts's
//     own dotenv files (rs/src/dotenv.rs, rs/src/config.rs);
//   - settings.yml wherever ts/scope.ts and ts/identity.ts read it
//     (rs/src/yaml.rs, rs/src/settings.rs), errors included;
//   - `slack @<who> <command> …` (rs/src/identity.rs);
//   - the global middleware: which token, and which writes are refused
//     (rs/src/middleware.rs, rs/src/bot_intent.rs).
//
// The cases run search, news and thread, the commands served natively, so
// every outcome below is the Rust's own. The refusals of writes are the
// binary's own for `send`; the other writes (`react`, …) pass through the
// hand-back until each is dispatched natively.
//
// settings-yaml.ts holds a corpus of settings.yml documents; the test at the
// bottom checks that bun still reads each as settings-yaml.json records,
// which is what the Rust's unit tests (`cargo test`) compare against.
import { describe, test, expect } from "../harness.ts";
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { ENABLED, WIN, answers, caseTest, native, seps, HERE, ONE, PROFILES_FILE, ROOT, RS_IMPL, SELF, TS_IMPL, all, dump, exits, handedBack, has, parity, run, same, type Case, type InlineFixtures, type Outcome, type Route } from "./runner.ts";
import { YAML_CASES, bunReads } from "./settings-yaml.ts";
import { DOTENV_CASES, bunLoads } from "./dotenv-corpus.ts";

const THREAD: InlineFixtures = { "conversations.replies": { ok: true, messages: [{ user: "U00000001", ts: "1700000000.000100", text: "root" }] }, "users.info__user=U00000001": { ok: true, user: { id: "U00000001", name: "alice" } } };
const auth = (token: string) => (o: Outcome) => expect(o.requests[0]?.auth).toBe(`Bearer ${token}`);
const noRequests = (o: Outcome) => expect(o.requests).toEqual([]);

// ─────────────────────────────── identities ───────────────────────────────

const GLOBAL_SETTINGS = ".config/slack-hub/settings.yml";
const IDENTITIES = `# who may act
identities:
  deploy-bot: { kind: bot,  env_file: ~/bot.env }   # SLACK_BOT_TOKEN in it
  ops-bot:    { kind: bot,  env: OPS_TOKEN }
  alice:      { kind: user, profile: other }
  carol:
    kind: user
    env_file: "~/carol.env"
  dave: {kind: user, env: DAVE_TOKEN}
  gone: {kind: bot, env_file: ~/missing.env}
  empty: {kind: bot, env_file: ~/empty.env}
prefix: [lane]
`;
const ID_FILES = {
  [GLOBAL_SETTINGS]: IDENTITIES,
  "bot.env": "# deploy bot\nexport SLACK_BOT_TOKEN = 'xoxb-deploy'  \nOTHER=1\n",
  "carol.env": "SLACK_TOKEN=\"xoxp-carol\"\r\n",
  "empty.env": "SLACK_TOKEN=xoxp-not-this-one\n",
};

const IDENTITY: Case[] = [
  { name: "@bot: the bot token from its env_file, for reads too", args: ["@deploy-bot", "search", "deploy"], files: ID_FILES, fixtures: ONE(), check: all(exits(0), auth("xoxb-deploy")) },
  { name: "@bot: the bot token from its env var", args: ["@ops-bot", "news", "-l", "3"], env: { OPS_TOKEN: "xoxb-ops" }, files: ID_FILES, fixtures: ONE(), check: auth("xoxb-ops") },
  { name: "@bot: thread", args: ["@deploy-bot", "thread", "C00000001", "1700000000.000100"], files: ID_FILES, fixtures: THREAD, check: auth("xoxb-deploy") },
  { name: "@user with a profile: SLACK_WORKSPACE, and SLACK_TOKEN dropped", args: ["@alice", "search", "deploy"], env: { SLACK_BOT_TOKEN: "xoxb-dropped" }, files: { ...ID_FILES, ...PROFILES_FILE }, fixtures: ONE(), check: auth("xoxp-other") },
  { name: "@user with a profile: a SLACK_TOKEN in a walked .env.local still wins", args: ["@alice", "search", "deploy"], files: { ...ID_FILES, ...PROFILES_FILE, "work/.slack-hub/.env.local": "SLACK_TOKEN=xoxp-walked\n" }, fixtures: ONE(), check: auth("xoxp-walked") },
  { name: "@user from an env_file (quoted, CRLF)", args: ["@carol", "search", "deploy"], files: ID_FILES, fixtures: ONE(), check: auth("xoxp-carol") },
  { name: "@user: -w still picks the profile", args: ["@carol", "search", "deploy", "-w", "other"], files: { ...ID_FILES, ...PROFILES_FILE }, fixtures: ONE(), check: auth("xoxp-other") },
  { name: "@user: no token from the env", args: ["@dave", "search", "deploy"], files: ID_FILES, check: all(exits(2), has("stderr", "Error: @dave: no DAVE_TOKEN in the environment"), noRequests) },
  { name: "@user: a bot token is refused", args: ["@dave", "search", "deploy"], env: { DAVE_TOKEN: "xoxb-x" }, files: ID_FILES, check: all(exits(2), has("stderr", "holds a bot token")) },
  { name: "@bot: a user token is refused", args: ["@ops-bot", "search", "deploy"], env: { OPS_TOKEN: "xoxp-x" }, files: ID_FILES, check: has("stderr", "is not a bot token (xoxb-)") },
  { name: "@bot: an env_file that cannot be read", args: ["@gone", "search", "deploy"], files: ID_FILES, check: has("stderr", "Error: @gone: cannot read ~/missing.env") },
  { name: "@bot: an env_file without the variable", args: ["@empty", "search", "deploy"], files: ID_FILES, check: has("stderr", "Error: @empty: no SLACK_BOT_TOKEN in ~/empty.env") },
  { name: "@unknown: the known ones, sorted", args: ["@nobody", "search", "deploy"], files: ID_FILES, check: all(exits(2), has("stderr", "Known: @alice, @carol, @dave, @deploy-bot, @empty, @gone, @ops-bot")) },
  { name: "@unknown: none configured", args: ["@alice", "search", "q"], check: has("stderr", "(none: add `identities:` to .slack-hub/settings.yml)") },
  { name: "@unknown: before a command not served natively", args: ["@nobody", "send", "#general", "hi"], files: ID_FILES, check: all(exits(2), has("stderr", "unknown identity @nobody")) },
  { name: "@unknown: with nothing after it", args: ["@nobody"], check: exits(2) },
  { name: "@unknown: before --help", args: ["@nobody", "--help"], check: exits(2) },
  {
    name: "identities: the nearest .slack-hub/ wins over the global one",
    args: ["@deploy-bot", "search", "deploy"], fixtures: ONE(),
    files: { ...ID_FILES, "work/.slack-hub/settings.yml": "identities:\n  deploy-bot: {kind: bot, env_file: ~/near.env}\n", "near.env": "SLACK_BOT_TOKEN=xoxb-near\n" },
    check: auth("xoxb-near"),
  },
  {
    name: "identities: settings.local.yml over settings.yml",
    args: ["@deploy-bot", "search", "deploy"], fixtures: ONE(),
    files: { ...ID_FILES, "work/.slack-hub/settings.yml": "x: 1\n", "work/.slack-hub/settings.local.yml": "identities:\n  deploy-bot:\n    kind: bot\n    env: LOCAL_BOT\n" },
    env: { LOCAL_BOT: "xoxb-local" }, check: auth("xoxb-local"),
  },
  {
    name: "identities: a restricted scope ignores settings.local.yml's",
    args: ["@local-only", "search", "deploy"],
    files: { "work/.slack-hub/settings.yml": "restrict_to_subscriptions: true\n", "work/.slack-hub/settings.local.yml": "identities:\n  local-only: {kind: bot}\n" },
    check: has("stderr", "unknown identity @local-only"),
  },
  {
    name: "identities: the global scope's settings.local.yml",
    args: ["@g", "search", "deploy"], env: { G_TOKEN: "xoxb-g" }, fixtures: ONE(),
    files: { ".config/slack-hub/settings.local.yml": "identities: {g: {kind: bot, env: G_TOKEN}}\n" }, check: auth("xoxb-g"),
  },
  { name: "identities: in the legacy ~/.config/slack-term/", args: ["@nobody", "search", "q"], files: { ".config/slack-term/settings.yml": "identities:\n  legacy: {kind: bot}\n" }, check: has("stderr", "Known: @legacy") },
  { name: "identities: an empty new global directory does not hide legacy settings", args: ["@nobody", "search", "q"], files: { ".config/slack-hub/": "", ".config/slack-term/settings.yml": "identities:\n  legacy: {kind: bot}\n" }, check: has("stderr", "Known: @legacy") },
  { name: "identities: an unrelated new global file does not hide legacy settings", args: ["@nobody", "search", "q"], files: { ".config/slack-hub/unrelated.txt": "x\n", ".config/slack-term/settings.yml": "identities:\n  legacy: {kind: bot}\n" }, check: has("stderr", "Known: @legacy") },
  { name: "identities: new global settings take precedence over legacy settings", args: ["@nobody", "search", "q"], files: { ".config/slack-hub/settings.yml": "identities:\n  hub: {kind: bot}\n", ".config/slack-term/settings.yml": "identities:\n  legacy: {kind: bot}\n" }, check: has("stderr", "Known: @hub") },
  { name: "identities: empty SLACK_HUB_HOME overrides a nonempty legacy override", args: ["@nobody", "search", "q"], env: { SLACK_HUB_HOME: "", SLACK_TERM_HOME: "{home}/ignored" }, files: { "work/settings.yml": "identities:\n  local: {kind: bot}\n", "ignored/settings.yml": "identities:\n  ignored: {kind: bot}\n" }, check: has("stderr", "Known: @local") },
  { name: "identities: empty legacy home override remains explicit", args: ["@nobody", "search", "q"], env: { SLACK_HUB_HOME: null, SLACK_TERM_HOME: "" }, files: { "work/settings.yml": "identities:\n  local: {kind: bot}\n", ".config/slack-term/settings.yml": "identities:\n  ignored: {kind: bot}\n" }, check: has("stderr", "Known: @local") },
  { name: "identities: in SLACK_HUB_HOME", args: ["@nobody", "search", "q"], env: { SLACK_HUB_HOME: "{home}/hub" }, files: { "hub/settings.yml": "identities:\n  hub: {kind: bot}\n", [GLOBAL_SETTINGS]: "identities:\n  ignored: {kind: bot}\n" }, check: has("stderr", "Known: @hub") },
  { name: "identities: in a parent's .slack-term/", args: ["@nobody", "search", "q"], files: { ".slack-term/settings.yml": "identities:\n  parent: {kind: user}\n" }, check: has("stderr", "Known: @parent") },
  {
    name: "identities: entries that are not identities are skipped",
    args: ["@nobody", "search", "q"],
    files: { [GLOBAL_SETTINGS]: "identities:\n  Bad: {kind: bot}\n  ok-1: {kind: bot, env: lower}\n  x: {kind: robot}\n  y: [kind, bot]\n  9: {kind: user, profile: 3}\n  \"q.r\": {kind: 'bot'}\n" },
    check: has("stderr", "Known: @9, @ok-1, @q.r"),
  },
  { name: "identities: a list is indexed", args: ["@nobody", "search", "q"], files: { [GLOBAL_SETTINGS]: "identities: [{kind: bot}, {kind: user}]\n" }, check: has("stderr", "Known: @0, @1") },
  { name: "identities: a BOM, CRLF and comments", args: ["@nobody", "search", "q"], files: { [GLOBAL_SETTINGS]: "\uFEFF# c\r\n---\r\nidentities:   # c\r\n  a:\r\n    kind: bot # c\r\n" }, check: has("stderr", "Known: @a") },
  { name: "identities: escapes in an env_file name", args: ["@b", "search", "q"], files: { [GLOBAL_SETTINGS]: "identities:\n  b: {kind: bot, env_file: \"~/t\\tab \\u00e9.env\"}\n" }, check: has("stderr", "cannot read ~/t\tab é.env") },
];

// ─────────────────────────────── settings.yml ───────────────────────────────

const SETTINGS: Case[] = [
  // Ordinary settings: read natively, and nothing about them changes a read.
  { name: "settings: news with a global settings.yml", args: ["news", "-l", "3"], files: { [GLOBAL_SETTINGS]: "x: 1\n" }, fixtures: ONE() },
  { name: "settings: a prefix", args: ["search", "q"], files: { [GLOBAL_SETTINGS]: "prefix: \"[x]\"\n" }, fixtures: ONE() },
  { name: "settings: a legacy global settings.yml", args: ["search", "q"], files: { ".config/slack-term/settings.yml": "x: 1\n" }, fixtures: ONE() },
  { name: "settings: SLACK_HUB_HOME's", args: ["search", "q"], env: { SLACK_HUB_HOME: "{home}/hub" }, files: { "hub/settings.yml": "x: 1\n" }, fixtures: ONE() },
  { name: "settings: the nearest .slack-hub/", args: ["search", "q"], files: { "work/.slack-hub/settings.yml": "x: 1\n" }, fixtures: ONE() },
  { name: "settings: a parent's .slack-term/", args: ["search", "q"], files: { ".slack-term/settings.yml": "x: 1\n" }, fixtures: ONE() },
  { name: "settings: thread with settings", args: ["thread", "C00000001", "1700000000.000100"], files: { [GLOBAL_SETTINGS]: "x: 1\n" }, fixtures: THREAD },
  {
    name: "settings: what `slack alias` writes",
    args: ["search", "q"], fixtures: ONE(),
    files: {
      "work/.slack-hub/settings.yml": "# slack-hub settings\nprefix: \"[lane]\"\nchannel: C00000001\nas_bot: true\nrestrict_to_subscriptions: true\nowner: ~/ws\nauto_subscribe: [D00000001]\nnudge_after_min: 30\n",
      "work/.slack-hub/settings.local.yml": "# Written by `slack alias set/unset`; wins over settings.yml. Safe to edit by hand.\nsubscriptions: \n  board: \n    channel: C00000001\n    thread_ts: \"1700000000.000100\"\n    added: 2026-01-02T03:04:05.678Z\n",
    },
  },
  { name: "settings: SLACK_HUB_HOME empty: settings.yml in the working directory", args: ["search", "q"], env: { SLACK_HUB_HOME: "" }, files: { "work/settings.yml/": "" }, check: all(exits(1), has("stderr", "settings.yml: EISDIR")) },

  // Files that cannot be read: the message ts/scope.ts throws, exit 1.
  { name: "settings: a settings.yml that is a directory", args: ["search", "q"], files: { [`${GLOBAL_SETTINGS}/`]: "" }, check: all(exits(1), has("stderr", "settings.yml: EISDIR: illegal operation on a directory, read"), noRequests) },
  { name: "settings: in the nearest .slack-hub/", args: ["news"], files: { "work/.slack-hub/settings.yml/": "" }, check: exits(1) },
  { name: "settings: SLACK_HUB_HOME is a file", args: ["search", "q"], env: { SLACK_HUB_HOME: "{home}/hub" }, files: { hub: "not a dir" }, check: (o) => {
    // On Windows a path through a file is one that is not there (ENOENT):
    // no settings, for the TypeScript as for the binary.
    if (!WIN) has("stderr", "ENOTDIR: not a directory, open '")(o);
  } },
  { name: "settings: SLACK_HUB_HOME is a file, with a trailing slash", args: ["thread", "C00000001", "1700000000.000100"], env: { SLACK_HUB_HOME: "{home}/./x/../hub/" }, files: { hub: "not a dir" }, check: exits(1) },
  { name: "settings: unreadable, read first by @who", args: ["@x", "search", "q"], files: { [`${GLOBAL_SETTINGS}/`]: "" }, check: exits(1) },
  { name: "settings: the token is resolved before settings are read", args: ["search", "q"], env: { SLACK_TOKEN: null }, files: { [`${GLOBAL_SETTINGS}/`]: "" }, check: has("stderr", "No Slack token found") },
  { name: "settings: the legacy-token warning, then the settings error", args: ["search", "q"], env: { SLACK_TOKEN: null, SLACK_MCP_XOXP_TOKEN: "xoxp-legacy" }, files: { ...PROFILES_FILE, ".slack-cli/workspace": "other", [`${GLOBAL_SETTINGS}/`]: "" }, check: all(has("stderr", "Warning:"), exits(1)) },
  { name: "settings: a settings.local.yml that is a directory is skipped", args: ["search", "q"], files: { [GLOBAL_SETTINGS]: "x: 1\n", ".config/slack-hub/settings.local.yml/": "" }, fixtures: ONE(), check: exits(0) },

  // What bun's own parser reads (the binary runs a port of it), and the
  // documents it fails on, in its words (`<file>: YAML Parse error: …`, exit 1).
  ...[
    "a: &x 1\nb: *x\n", "a: !!str 1\n", "%YAML 1.2\n---\na: 1\n", "---\na: 1\n---\nb: 2\n", "a: 1\n...\n", "x: .inf\n", "x: 0x10\n", "x: 12345678901234567\n",
    "a: [\n  x\n]\n", "[a]: b\n", "a: |\n", "base: &b {prefix: \"[x]\"}\n<<: *b\n", "prefix: !!str 5\n", "- a\n- b\n", "a:\tb\n",
  ].map((yaml): Case => ({ name: `settings.yml: ${JSON.stringify(yaml)}`, args: ["search", "q"], files: { [GLOBAL_SETTINGS]: yaml }, fixtures: ONE(), check: exits(0) })),
  ...[
    ["\ta: 1\n", "Tab characters cannot be used as indentation"], ["a: b\n- c\n", "Unexpected token"], ["a: [b\n", "Unexpected token"], ["a: b: c\n", "Unexpected token"],
    ["a: \"x\n", "Unexpected EOF"], ["a: *b\n", "Unresolved alias"], ["a: \"\\q\"\n", "Unexpected character"], ["%YAML 1.2\n%YAML 1.2\n---\n", "Multiple YAML directives"],
    ["a: &x &y 1\n", "Multiple anchors"], ["a: !e!x 1\n", "Unresolved tag handle"],
  ].map(([yaml, why]: string[]): Case => ({ name: `settings.yml: ${JSON.stringify(yaml)}`, args: ["search", "q"], files: { [GLOBAL_SETTINGS]: yaml! }, check: all(exits(1), has("stderr", `settings.yml: YAML Parse error: ${why}\n`), noRequests) })),
  { name: "settings.local.yml bun fails on (it skips it)", args: ["search", "q"], files: { ".config/slack-hub/settings.local.yml": "a: [b\n" }, fixtures: ONE(), check: exits(0) },
  { name: "@who: settings.yml bun fails on", args: ["@x", "search", "q"], files: { [GLOBAL_SETTINGS]: "a: b: c\n" }, check: all(exits(1), has("stderr", "YAML Parse error: Unexpected token")) },
  { name: "@who: identities through an alias and a merge key", args: ["@nobody", "search", "q"], files: { [GLOBAL_SETTINGS]: "bot: &bot {kind: bot}\nidentities:\n  a: *bot\n  b:\n    <<: *bot\n    env: B\n" }, check: has("stderr", "Known: @a, @b") },
  { name: "settings.yml: a settings.yml that is not UTF-8", args: ["@nobody", "search", "q"], build: (home) => (mkdirSync(join(home, ".config/slack-hub"), { recursive: true }), writeFileSync(join(home, GLOBAL_SETTINGS), Buffer.from("identities:\n  a\xff: {kind: bot}\n  b: {kind: bot}\n", "latin1"))), check: has("stderr", "Known: @b") },
];

// A document bun reads into an object that holds itself, which the binary
// cannot hold: an error of its own, exit 1 (bun goes on).
native("native: settings.yml the binary cannot hold", [
  { name: "settings.yml: a cyclic alias", args: ["search", "q"], files: { [GLOBAL_SETTINGS]: "a: &x [*x]\n" }, expect: (o) => answers({ stderr: "<tmp>/home/.config/slack-hub/settings.yml: a cyclic alias (an alias inside the node it names) is not supported\n", exit: 1 })({ ...o, stderr: seps(o.stderr) }) },
]);

// ─────────────────────────────── the middleware ───────────────────────────────

const TWO_IDS = { [GLOBAL_SETTINGS]: "identities:\n  alice: {kind: user, profile: other}\n  deploy-bot: {kind: bot}\n" };
const MIDDLEWARE: Case[] = [
  // Reads are never refused.
  { name: "middleware: a read with SLACK_BOT_TOKEN exported and no SLACK_TOKEN", args: ["search", "deploy"], env: { SLACK_TOKEN: null, SLACK_BOT_TOKEN: "xoxb-exported" }, fixtures: ONE(), check: auth("xoxb-exported") },
  { name: "middleware: a read inside an agent, with several identities", args: ["news", "-l", "2"], env: { CLAUDECODE: "1", AY_AGENT_ID: "x" }, files: TWO_IDS, fixtures: ONE(), check: exits(0) },
  { name: "middleware: a read with a project's bot token", args: ["search", "deploy"], env: { SLACK_TOKEN: null }, files: { ...PROFILES_FILE, ".slack-cli/workspace": "other", "work/.slack-cli/.env.local": "SLACK_BOT_TOKEN=xoxb-project\n" }, fixtures: ONE(), check: auth("xoxp-other") },
  { name: "middleware: --as-user on a read inside an agent", args: ["search", "deploy", "--as-user"], env: { CLAUDECODE: "1" }, files: TWO_IDS, fixtures: ONE() },

];

// ─────────────────────────────── dotenv ───────────────────────────────

const DOTENV: Case[] = [
  // bun's own .env files in the working directory.
  { name: "bun .env: a .env in the cwd", args: ["search", "q"], env: { SLACK_TOKEN: null }, files: { "work/.env": "SLACK_TOKEN=xoxp-x\n" }, fixtures: ONE(), check: auth("xoxp-x") },
  { name: "bun .env: a .env.local", args: ["search", "q"], files: { "work/.env.local": "X=1\n" }, fixtures: ONE() },
  { name: "bun .env: a .env.development", args: ["search", "q"], files: { "work/.env.development": "X=1\n" }, fixtures: ONE() },
  { name: "bun .env: a .env.production.local, not loaded", args: ["search", "q"], files: { "work/.env.production.local": "X=1\nSLACK_TOKEN=xoxp-prod\n" }, fixtures: ONE(), check: auth("xoxp-fake") },
  { name: "bun .env: a .env.test", args: ["search", "q"], files: { "work/.env.test": "X=1\n" }, fixtures: ONE() },
  {
    name: "bun .env: export, quotes, comments, blanks",
    args: ["search", "q"], env: { SLACK_TOKEN: null }, fixtures: ONE(),
    files: { "work/.env": "\uFEFF# comment\n\n  export SLACK_TOKEN = \"xoxc-quoted\"  # trailing\r\nSLACK_COOKIE=xoxd-a#b\nUNUSED='x y'\nEMPTY=\n" },
    check: (o) => expect(o.requests[0]?.cookie).toBe("d=xoxd-a"),
  },
  { name: "bun .env: \"\\n\" in double quotes is a newline", args: ["search", "q"], env: { SLACK_TOKEN: null }, files: { ...PROFILES_FILE, "work/.env": "SLACK_WORKSPACE=\"x\\ny\"\n" }, check: has("stderr", 'Workspace "x\ny" not found') },
  { name: "bun .env: $VAR and ${VAR} from the environment", args: ["search", "q"], env: { SLACK_TOKEN: null, SUFFIX: "abc" }, files: { "work/.env": "SLACK_TOKEN=xoxp-$SUFFIX-${SUFFIX}\n" }, fixtures: ONE(), check: auth("xoxp-abc-abc") },
  { name: "bun .env: an unset $VAR is empty", args: ["search", "q"], env: { SLACK_TOKEN: null }, files: { "work/.env": "SLACK_TOKEN=\"$NOT_SET\"\n" }, check: has("stderr", "No Slack token found") },
  { name: "bun .env: a TZ the environment already has is ignored", args: ["news", "-l", "3"], files: { "work/.env": "TZ=UTC\n" }, fixtures: ONE() },
  { name: "bun .env: the shell's value wins", args: ["search", "q"], files: { "work/.env": "SLACK_TOKEN=xoxp-file\n" }, fixtures: ONE(), check: auth("xoxp-fake") },
  { name: "bun .env: .env.local beats .env, .env.development.local beats both", args: ["search", "q"], env: { SLACK_TOKEN: null }, files: { "work/.env": "SLACK_TOKEN=xoxp-env\nSLACK_COOKIE=c-env\n", "work/.env.local": "SLACK_TOKEN=xoxp-local\n", "work/.env.development.local": "SLACK_TOKEN=xoxp-devlocal\n" }, fixtures: ONE(), check: auth("xoxp-devlocal") },
  { name: "bun .env: NODE_ENV=production", args: ["search", "q"], env: { SLACK_TOKEN: null, NODE_ENV: "production" }, files: { "work/.env.production": "SLACK_TOKEN=xoxp-prod\n", "work/.env.development": "SLACK_TOKEN=xoxp-dev\n" }, fixtures: ONE(), check: auth("xoxp-prod") },
  // Under NODE_ENV=test bun skips .env.local; ts/cli.ts reads it with its own parser.
  { name: "bun .env: NODE_ENV=test leaves .env.local to ts/cli.ts", args: ["search", "q"], env: { SLACK_TOKEN: null, NODE_ENV: "test" }, files: { "work/.env.local": "SLACK_TOKEN=xoxp-a # note\n" }, fixtures: ONE(), check: auth("xoxp-a # note") },
  { name: "bun .env: otherwise bun reads it first", args: ["search", "q"], env: { SLACK_TOKEN: null }, files: { "work/.env.local": "SLACK_TOKEN=xoxp-a # note\n" }, fixtures: ONE(), check: auth("xoxp-a") },
  { name: "bun .env: NODE_ENV from a .env changes nothing bun loads", args: ["search", "q"], env: { SLACK_TOKEN: null }, files: { "work/.env": "NODE_ENV=production\n", "work/.env.production": "SLACK_TOKEN=xoxp-prod\n", "work/.env.development": "SLACK_TOKEN=xoxp-dev\n" }, fixtures: ONE(), check: auth("xoxp-dev") },
  {
    // bun loads it before ts/slack.ts reads it: unlike ts/cli.ts's own dotenv files.
    name: "bun .env: SLACK_RATELIMIT_WAIT_SEC counts", args: ["search", "q"], env: { SLACK_RATELIMIT_WAIT_SEC: null },
    files: { "work/.env": "SLACK_RATELIMIT_WAIT_SEC=0\n" }, fixtures: { "search.messages": { __status: 429, __retryAfter: 1, ok: false } }, check: has("stderr", "retry after 1s"),
  },
  { name: "bun .env: SLACK_BOT_TOKEN, on a read", args: ["search", "q"], env: { SLACK_TOKEN: null }, files: { ...PROFILES_FILE, ".slack-cli/workspace": "other", "work/.env": "SLACK_BOT_TOKEN=xoxb-cwd\n" }, fixtures: ONE() },
  { name: "bun .env: an identity's env var from it", args: ["@ops-bot", "search", "q"], files: { ...ID_FILES, "work/.env": "OPS_TOKEN=xoxb-from-env\n" }, fixtures: ONE(), check: auth("xoxb-from-env") },
];

// Writes the middleware refuses before any handler runs. `send` is served
// natively (tests/parity/send.test.ts has its own refusal cases), so its
// cases here are the binary's own; the other writes are still handed to the
// package's JavaScript (the real ts/cli.ts here), and these cases become the
// proof for each as it is dispatched natively.
const REFUSALS: Case[] = [
  { name: "refused: send with SLACK_BOT_TOKEN exported", args: ["send", "#general", "hi"], env: { SLACK_TOKEN: null, SLACK_BOT_TOKEN: "xoxb-exported" }, files: { ...PROFILES_FILE, ".slack-cli/workspace": "other" }, check: all(exits(2), has("stderr", "SLACK_BOT_TOKEN is exported in the environment"), noRequests) },
  { name: "refused: react has no --as-bot default", args: ["react", "#general:1700000000.000100", "eyes"], env: { SLACK_TOKEN: null }, files: { ...PROFILES_FILE, ".slack-cli/workspace": "other", "work/.slack-cli/.env.local": "SLACK_BOT_TOKEN=xoxb-project\n" }, check: has("stderr", "set in <tmp>/home/work/.slack-cli/.env.local") },
  { name: "refused: send inside an agent", args: ["send", "#general", "hi"], env: { CLAUDECODE: "1" }, files: TWO_IDS, check: all(exits(2), has("stderr", "from inside an agent (CLAUDECODE is set)")) },
  { name: "refused: --as-user inside an agent", args: ["pinlog", "new", "#general", "x", "--as-user"], env: { AGENT_YES_PID: "1" }, check: has("stderr", "--as-user is not accepted from an agent") },
  { name: "refused: several identities, none named", args: ["channels", "invite", "#general", "@bob"], files: TWO_IDS, check: has("stderr", "several identities are configured (@alice | @deploy-bot)") },
  { name: "refused: @user with --as-bot", args: ["@alice", "send", "#general", "hi", "--as-bot"], files: { ...TWO_IDS, ...PROFILES_FILE }, check: has("stderr", "Error: @alice is a user identity, but --as-bot was given") },
  { name: "refused: a write with no token", args: ["send", "#general", "hi"], env: { SLACK_TOKEN: null }, check: has("stderr", "No Slack token found") },
  { name: "refused: bun's .env SLACK_BOT_TOKEN reads as exported", args: ["send", "#general", "hi"], env: { SLACK_TOKEN: null }, files: { ...PROFILES_FILE, ".slack-cli/workspace": "other", "work/.env": "SLACK_BOT_TOKEN=xoxb-cwd\n" }, check: has("stderr", "exported in the environment") },
];

parity("parity: identities (`slack @<who> …`)", IDENTITY);
parity("parity: settings.yml", SETTINGS);
parity("parity: the global middleware", MIDDLEWARE);
parity("parity: dotenv files", DOTENV);

// Every form bun's own .env parser reads (rs/src/dotenv.rs is a port of it),
// and the variables bun's runtime also reads, which are only values here.
parity("parity: bun's .env forms", [
  ...[
    "X=$Y\nY=1\n", "X=\"a\\tb\"\n", "X=\"multi\nline\"\n", "X='$HOME'\n", "X=`bt`\n", "X: v\n", "X.Y=1\n", "BARE\n", "X=a\\b\n", "X=${Y:-d}\n", "X=a\rb\n",
    "NO_COLOR=1\n", "BUN_CONFIG_VERBOSE_FETCH=1\n", "NODE_OPTIONS=--x\n", "LANG=C\n", "SLACK_TOKEN=${NOPE:-xoxp-from-default}\n", "export SLACK_TOKEN='xoxp-q'\n",
  ].map((text) => ({ name: `bun .env: ${JSON.stringify(text)}`, args: ["search", "q"], env: { SLACK_TOKEN: null }, files: { "work/.env": text } })),
  { name: "bun .env: TZ, when the environment has none", args: ["search", "q"], env: { TZ: null }, files: { "work/.env": "TZ=UTC\n" } },
  { name: "bun .env: a .env that is a directory", args: ["search", "q"], files: { "work/.env.local/": "" } },
]);

describe("dotenv corpus", () => {
  test("bun loads each set of files as dotenv.json records", { timeout: 120_000 }, () => {
    const file = join(HERE, "dotenv.json");
    const records = bunLoads(DOTENV_CASES);
    if (process.env.PARITY_WRITE_DOTENV === "1") writeFileSync(file, JSON.stringify({ records }, null, 1) + "\n");
    expect(JSON.parse(readFileSync(file, "utf8")).records).toEqual(JSON.parse(JSON.stringify(records)));
  });
});

describe.skipIf(!ENABLED || SELF)("parity: writes the middleware refuses", () => {
  for (const c of REFUSALS) {
    caseTest(c, 60_000, async () => {
      const tsOut = await run(TS_IMPL, c);
      c.check?.(tsOut);
      const rsOut = await run(RS_IMPL, c, { SLACK_HUB_PACKAGE_ROOT: ROOT });
      dump(c.name, { ts: tsOut, rs: rsOut });
      same(rsOut, tsOut);
    });
  }
});

// ─────────────────────────────── hand-backs ───────────────────────────────

// What the Rust does not read, so the JavaScript answers.
const HANDED_BACK: Route[] = [
  { name: "@who: a command not served natively", args: ["@b", "stream", "-e", "("], files: { [GLOBAL_SETTINGS]: "identities: {b: {kind: bot}}\n" }, env: { SLACK_BOT_TOKEN: "xoxb-b" } },
];

handedBack("parity: what the middleware hands back to the JavaScript", HANDED_BACK);

// ─────────────────────────────── the YAML corpus ───────────────────────────────

describe("settings.yml corpus", () => {
  test("bun reads each document as settings-yaml.json records", { timeout: 60_000 }, async () => {
    const file = join(HERE, "settings-yaml.json");
    const records = await bunReads(YAML_CASES);
    if (process.env.PARITY_WRITE_YAML === "1") writeFileSync(file, JSON.stringify({ cases: records }, null, 1) + "\n");
    expect(JSON.parse(readFileSync(file, "utf8")).cases).toEqual(JSON.parse(JSON.stringify(records)));
  });
});
