// Parity: the command line, read as yargs reads it (rs/src/yargs.rs).
//
// What yargs answers before any command handler runs is the binary's to
// answer: --help for every command path, --version, the usage error yargs
// finds before the global middleware ("Not enough non-option arguments") and,
// once the middleware (rs/src/middleware.rs) has run and let the command line
// through, every other usage error, for every command: the middleware's own
// output and exits come first, as in the TypeScript. These cases compare it
// with the TypeScript, in every language yargs ships and at any terminal
// width.
//
// The command table, the layout of every help page and yargs' strings are
// generated from ts/cli.ts and node_modules/yargs into rs/src/cli_table.rs by
// scripts/cli-table.ts; the first test fails while that file is stale.

import { spawnSync } from "node:child_process";
import { readFileSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { terminalOutput } from "../terminal-output.ts";
import { describe, expect, test } from "../harness.ts";
import {
  AUTH, DEPLOY_MATCHES, ENABLED, HAVE_PTY, PTY, ROOT, RS_IMPL, SELF, TS_IMPL, USERS, all, ch, exits, has, onATerminal, page,
  native, parity, pkg, PROFILES_FILE, run, same, type Case, type Impl, type InlineFixtures,
} from "./runner.ts";

// ─────────────────────────────── the table ───────────────────────────────

describe("cli table", () => {
  test("rs/src/cli_table.rs and rs/src/cli_corpus.json are generated from the current ts/cli.ts", { timeout: 180_000 }, () => {
    const r = spawnSync(process.execPath, [join(ROOT, "scripts", "cli-table.ts"), "--check"], { encoding: "utf8" });
    // Its stderr says what is stale, or why the generator failed.
    expect(r.status === 0 ? "" : `exit ${r.status}: ${r.stderr}`).toBe("");
  });
});

/** Every command path in the generated table, as typed (aliases included). */
const TABLE = readFileSync(join(ROOT, "rs", "src", "cli_table.rs"), "utf8");
const PATHS: string[] = [...TABLE.slice(TABLE.indexOf("pub const HELP: &[(&str, u16)] = &[")).split("\n];")[0]!.matchAll(/^ {4}\(("[^"]*"), \d+\),$/gm)].map((m) => JSON.parse(m[1]!));
if (PATHS.length < 100) throw new Error(`only ${PATHS.length} command paths read from rs/src/cli_table.rs`);
const words = (path: string): string[] => (path ? path.split(" ") : []);

/** The package's own root: --version reads its package.json, as yargs does. */
const WITH_ROOT = { SLACK_HUB_PACKAGE_ROOT: ROOT };
// The package version must match. The engine and its fallback banner differ.
const VERSION_RUNTIME = [/\((?:rust|bun|node),[^\n]*\)(?:\n-> [^\n]+)?/g];

// ─────────────────────────────── help ───────────────────────────────

parity("cli: --help for every command path", PATHS.map((p) => ({
  name: `slack ${p}${p ? " " : ""}--help`, args: [...words(p), "--help"], check: all(exits(0), has("stdout", "Options:")),
})));

parity("cli: help, asked for other ways", [
  { name: "-h", args: ["-h"], check: exits(0) },
  { name: "help", args: ["help"], check: has("stdout", "slack <command>") },
  { name: "search help", args: ["search", "help"], check: has("stdout", "slack search <query>") },
  { name: "help as the last word, after positionals", args: ["send", "#general", "help"], check: has("stdout", "slack send <target> <message>") },
  { name: "channel ls help", args: ["channel", "ls", "help"], check: exits(0) },
  { name: "ch list -h (aliases, as typed)", args: ["ch", "list", "-h"], check: has("stdout", "slack ch ls") },
  { name: "channels --help", args: ["channels", "--help"], check: has("stdout", "slack channels ls") },
  { name: "msgs --help: the command's own name, not the alias typed", args: ["msgs", "--help"], check: has("stdout", "slack read [target]") },
  { name: "--help before the command", args: ["--help", "search"], check: has("stdout", "slack search <query>") },
  { name: "--help with an unknown command", args: ["bogus", "--help"], check: has("stdout", "slack <command>") },
  { name: "--help with an unknown option", args: ["search", "--bogus", "--help"], check: exits(0) },
  { name: "--help without its positionals", args: ["thread", "--help"], check: exits(0) },
  { name: "--help wins over --version", args: ["--version", "--help"], check: has("stdout", "Commands:") },
  { name: "-h with a value", args: ["-h", "true"], check: exits(0) },
  { name: "a default command's parent: lists --help", args: ["lists", "--help"], check: exits(0) },
  { name: "lists <ref> --help is still lists' help", args: ["lists", "x", "--help"], check: exits(0) },
  { name: "todos --help", args: ["todos", "--help"], check: exits(0) },
  { name: "auth login --help", args: ["auth", "login", "--help"], check: exits(0) },
  { name: "a hidden command: login --help", args: ["login", "--help"], check: exits(0) },
  { name: "bun drops a leading --", args: ["--", "--help"], check: has("stdout", "Commands:") },
  { name: "--help=false is no help", args: ["--help=false"], check: exits(1) },
  { name: "LANG=C", args: ["--help"], env: { LANG: "C.UTF-8" }, check: exits(0) },
  { name: "LC_ALL=en_US.UTF-8", args: ["search", "--help"], env: { LC_ALL: "en_US.UTF-8", LANG: "ja_JP.UTF-8" }, check: exits(0) },
  { name: "LANG=en_GB", args: ["--help"], env: { LANG: "en_GB.UTF-8" }, check: exits(0) },
  { name: "an empty YARGS_DISABLE_WRAP", args: ["--help"], env: { YARGS_DISABLE_WRAP: "" }, check: exits(0) },
  { name: "help, with a settings.yml", args: ["search", "--help"], files: { ".config/slack-hub/settings.yml": "prefix: \"[x]\"\n" }, check: exits(0) },
]);

// ─────────────────────────────── --version ───────────────────────────────

parity("cli: --version", [
  { name: "--version", args: ["--version"], check: all(exits(0), (o) => expect(o.stdout).toMatch(/^\d+\.\d+\.\d+/)) },
  { name: "--version after a command", args: ["search", "q", "--version"], check: exits(0) },
  { name: "--version without the command's positionals", args: ["thread", "--version"], check: exits(0) },
  { name: "--version with an unknown command", args: ["bogus", "--version"], check: exits(0) },
  { name: "--version with an unknown option", args: ["--version", "--bogus"], check: exits(0) },
  { name: "--version=true", args: ["--version=true"], check: exits(0) },
].map((c) => ({ ...c, env: WITH_ROOT, mask: VERSION_RUNTIME })));

// From an installed package: the version in its package.json, else (a
// package.json without one, where yargs would print "unknown") the binary's
// own.
describe.skipIf(!ENABLED || SELF)("cli: --version is answered by the binary", () => {
  test("the version in the package root's package.json", { timeout: 60_000 }, async () => {
    const root = pkg();
    try {
      writeFileSync(join(root, "package.json"), JSON.stringify({ name: "slack-hub", version: "9.8.7" }));
      const out = await run(RS_IMPL, { args: ["--version"] }, { HOME: null, SLACK_HUB_PACKAGE_ROOT: root });
      expect({ stdout: out.stdout, stderr: out.stderr, exit: out.exit }).toEqual({ stdout: "9.8.7 (rust, release)\n", stderr: "", exit: 0 });
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });
  test("a package.json without a version: the binary's own", { timeout: 60_000 }, async () => {
    const root = pkg();
    try {
      const out = await run(RS_IMPL, { args: ["--version"] }, { HOME: null, SLACK_HUB_PACKAGE_ROOT: root });
      expect(out.exit).toBe(0);
      expect(out.stderr).toBe("");
      expect(out.stdout).toMatch(/^\d+\.\d+\.\d+\S* \(rust, release\)\n$/);
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });
});

// ─────────────────────────────── usage errors ───────────────────────────────

const fails = (text: string) => all(exits(1), has("stderr", text));

parity("cli: usage errors before the global middleware", [
  { name: "no arguments", args: [], check: fails("Specify a command. Run with --help for usage.\n\nslack <command>") },
  { name: "an unknown option, no command", args: ["--bogus"], check: fails("Specify a command.") },
  { name: "only global options", args: ["-w", "acme", "--as-user"], check: fails("Specify a command.") },
  { name: "search without a query", args: ["search"], check: fails("Not enough non-option arguments: got 0, need at least 1") },
  { name: "search -- q: arguments after -- are not positionals", args: ["search", "--", "q"], check: fails("got 0, need at least 1") },
  { name: "search without a query, no token", args: ["search", "--bogus"], env: { SLACK_TOKEN: null }, check: fails("Not enough non-option arguments") },
  { name: "thread without positionals", args: ["thread"], check: fails("got 0, need at least 2") },
  { name: "thread with one", args: ["thread", "C00000001"], check: fails("got 1, need at least 2") },
  { name: "send without a message", args: ["send", "#general"], check: fails("got 1, need at least 2") },
  { name: "done without a ref (variadic)", args: ["done"], check: fails("need at least 1") },
  { name: "upload without files (variadic)", args: ["upload", "#general"], check: fails("got 1, need at least 2") },
  { name: "channel invite without users", args: ["ch", "invite", "#general"], check: fails("slack ch invite <channel> <users..>") },
  { name: "edit without its new text", args: ["edit", "x"], check: fails("need at least 2") },
  { name: "lists: its $0 default command needs a ref", args: ["lists"], check: fails("slack lists") },
  { name: "lists with an unknown option", args: ["lists", "--bogus"], check: fails("need at least 1") },
  { name: "pinlog set without a board", args: ["pinlog", "set"], check: fails("need at least 1") },
  { name: "agent run without a target", args: ["agent", "run"], check: fails("need at least 1") },
  { name: "agent status without a status", args: ["agent", "status", "x"], check: fails("got 1, need at least 2") },
  { name: "a usage error after a global option", args: ["-w", "acme", "download"], check: fails("need at least 1") },
]);

parity("cli: usage errors where the middleware lets everything through", [
  { name: "sent with an unknown option", args: ["sent", "--bogus"], check: fails("Unknown argument: bogus\n\nslack sent [query]") },
  { name: "sent with two queries", args: ["sent", "a", "b"], check: fails("Unknown argument: b") },
  { name: "sent --kind with no such kind", args: ["sent", "--kind", "post"], check: fails("Invalid values:\n  Argument: kind, Given: \"post\", Choices: \"send\", \"ask\", \"poll\", \"edit\"") },
  { name: "sent --kind twice, both wrong", args: ["sent", "--kind", "a", "--kind", "b"], check: fails("Given: \"a\", \"b\"") },
  { name: "sent --kind as a number", args: ["sent", "--kind=5"], check: fails("Given: \"5\"") },
  { name: "sent: kebab and camel case of an unknown option", args: ["sent", "--foo-bar"], check: fails("Unknown arguments: foo-bar, fooBar") },
  { name: "sent: a short option cluster", args: ["sent", "-abc"], check: fails("Unknown arguments: a, b, c") },
  { name: "sent: numeric options come first", args: ["sent", "--b", "x", "--5", "y", "--a", "z"], check: fails("Unknown arguments: 5, b, a") },
  { name: "sent: a dotted option", args: ["sent", "--a.b", "1"], check: fails("Unknown argument: a") },
  { name: "sent: --=a=b", args: ["sent", "--=a=b"], check: fails("Unknown arguments: -, \"\"") },
  { name: "sent: an option given an empty value", args: ["sent", "--x="], check: fails("Unknown argument: x") },
  { name: "sent: -x5", args: ["sent", "-x5"], check: fails("Unknown argument: x") },
  { name: "sent: --no-x", args: ["sent", "--no-x"], check: fails("Unknown argument: x") },
  { name: "sent: a positional and extra ones after --", args: ["sent", "q", "r", "--", "s"], check: fails("Unknown argument: r") },
  { name: "an unknown command after --", args: ["--", "--", "x"], check: exits(0) },
  { name: "global options and -- only: yargs does nothing", args: ["--workspace", "x", "--", "y"], check: all(exits(0), (o) => expect(o.stdout + o.stderr).toBe("")) },
  { name: "auth with an unknown subcommand", args: ["auth", "bogus"], check: fails("Unknown argument: bogus\n\nslack auth") },
  { name: "auth save without --envfile", args: ["auth", "save"], check: fails("Missing required argument: envfile") },
  { name: "auth token --bogus", args: ["auth", "token", "--bogus"], check: fails("Unknown argument: bogus") },
  { name: "auth login (its $0) with an unknown option", args: ["auth", "login", "--bogus"], check: fails("Unknown argument: bogus") },
  { name: "login --bogus (a hidden command)", args: ["login", "--bogus"], check: fails("Unknown argument: bogus") },
  { name: "relay without a subcommand", args: ["relay"], check: fails("Specify a relay subcommand (init, health)\n\nslack relay") },
  { name: "relay with an unknown subcommand", args: ["relay", "bogus"], check: fails("Unknown argument: bogus") },
  { name: "relay init with two dirs", args: ["relay", "init", "a", "b"], check: fails("Unknown argument: b") },
  { name: "agent without a subcommand", args: ["agent"], check: fails("Choose agent status or agent run.") },
  { name: "agent status with no such status", args: ["agent", "status", "C00000001:1700000000.000100", "busy"], check: fails("Invalid values:\n  Argument: status, Given: \"busy\"") },
  { name: "agent status --bogus", args: ["agent", "status", "x", "active", "--bogus"], check: fails("Unknown argument: bogus") },
  { name: "agent run: -- arguments are the command, not unknown", args: ["agent", "run", "x", "--bogus", "--", "sleep", "1"], check: fails("Unknown argument: bogus") },
  { name: "a usage error with no token at all", args: ["sent", "--bogus"], env: { SLACK_TOKEN: null }, check: fails("Unknown argument: bogus") },
]);

// ─────────────────────── shapes search, news, thread now take ───────────────────────

const THREAD: InlineFixtures = { "conversations.replies": { ok: true, messages: DEPLOY_MATCHES.slice(0, 3) }, ...USERS, ...AUTH };
const NEWS: InlineFixtures = { ...USERS, ...AUTH, "search.messages": page([{ type: "message", user: "U00000001", ts: "1700000000.000100", text: "hi <@U00000009>", channel: ch("general") }]) };

parity("cli: option shapes the native commands take", [
  { name: "search -n10 (attached value)", args: ["search", "deploy", "-n10"] },
  { name: "search -n=10", args: ["search", "deploy", "-n=10"] },
  { name: "search --count 010 (Number() reads 10)", args: ["search", "deploy", "--count", "010"] },
  { name: "search --count 1e1", args: ["search", "deploy", "--count", "1e1"] },
  { name: "search --count with no value (its default)", args: ["search", "deploy", "--count"] },
  { name: "search --json twice", args: ["search", "deploy", "--json", "--json"], check: has("stdout", '"matches"') },
  { name: "search --no-json", args: ["search", "deploy", "--no-json"] },
  { name: "search --json=false", args: ["search", "deploy", "--json=false"] },
  { name: "search --json false", args: ["search", "deploy", "--json", "false"] },
  { name: "search --asUser", args: ["search", "deploy", "--asUser"] },
  { name: "search with a dash-led query", args: ["search", "-5"], fixtures: { "search.messages": page([]) } },
  { name: "search with -- arguments after the query", args: ["search", "deploy", "--", "x"] },
  { name: "search: a global option before the command", args: ["-w", "acme", "search", "deploy"], check: has("stderr", "Workspace \"acme\" not found") },
  { name: "search: the query is not a number", args: ["search", "0x10"], fixtures: { "search.messages": page([]) } },
  { name: "search -- first (bun drops it)", args: ["--", "search", "deploy"] },
  { name: "news --limit with no value (its default)", args: ["news", "--limit"], fixtures: NEWS },
  { name: "news -l5", args: ["news", "-l5"], fixtures: NEWS },
  { name: "news -l=2", args: ["news", "-l=2"], fixtures: NEWS },
  { name: "thread -n5", args: ["thread", "C00000001", "1700000000.000100", "-n5"], fixtures: THREAD },
  { name: "thread --limit 050", args: ["thread", "C00000001", "1700000000.000100", "--limit", "050"], fixtures: THREAD },
  { name: "thread --format text", args: ["thread", "C00000001", "1700000000.000100", "--format", "text"], fixtures: THREAD },
  { name: "thread --no-json", args: ["thread", "C00000001", "1700000000.000100", "--no-json"], fixtures: THREAD },
]);

// ─────────────────── usage errors after the global middleware ───────────────────

const OPS_BOT = { ".config/slack-hub/settings.yml": "identities:\n  ops-bot: {kind: bot, env: OPS_TOKEN}\n" };
const LEGACY_TOKEN = { env: { SLACK_TOKEN: null, SLACK_MCP_XOXP_TOKEN: "xoxp-legacy" }, files: { ...PROFILES_FILE, ".slack-cli/workspace": "other" } };

// A command that only groups others, given nothing but `--` arguments:
// yargs finds no error and runs no handler; the command ends, exit 0.
parity("cli: a command group with no subcommand runs nothing", [
  { name: "agent -- x", args: ["agent", "--", "x"], check: all(exits(0), (o) => expect(o.stdout + o.stderr).toBe("")) },
  { name: "channel -- x", args: ["channel", "--", "x"], check: exits(0) },
  { name: "relay -- x, no token", args: ["relay", "--", "x"], env: { SLACK_TOKEN: null }, check: exits(0) },
  { name: "channel -- x, no token: the middleware's error", args: ["channel", "--", "x"], env: { SLACK_TOKEN: null }, check: all(exits(1), has("stderr", "No Slack token found")) },
]);

parity("cli: usage errors after the global middleware", [
  { name: "an unknown command", args: ["bogus"], check: fails("Unknown argument: bogus\n\nslack <command>") },
  { name: "an unknown command, no token: the middleware's error", args: ["bogus"], env: { SLACK_TOKEN: null }, check: all(exits(1), has("stderr", "No Slack token found")) },
  { name: "help is not a command (search, a command name, is not unknown)", args: ["help", "search"], check: fails("Unknown argument: help\n") },
  { name: "search with an unknown option", args: ["search", "q", "--bogus"], check: fails("Unknown argument: bogus\n\nslack search <query>") },
  { name: "search with two queries", args: ["search", "a", "b"], check: fails("Unknown argument: b") },
  { name: "search with an unknown option, no token", args: ["search", "q", "--bogus"], env: { SLACK_TOKEN: null }, check: has("stderr", "No Slack token found") },
  { name: "news with an argument", args: ["news", "x"], check: fails("Unknown argument: x") },
  { name: "news --json", args: ["news", "--json"], check: fails("Unknown argument: json") },
  { name: "thread with three positionals", args: ["thread", "C00000001", "1700000000.000100", "x"], check: fails("Unknown argument: x") },
  { name: "thread --format with no such format", args: ["thread", "C00000001", "1700000000.000100", "--format", "xml"], check: fails("Argument: format, Given: \"xml\", Choices: \"text\", \"jsonl\", \"tsv\"") },
  { name: "channel without a subcommand: the message null", args: ["channel"], check: (o) => expect(o.stderr.startsWith("null\n\nslack channel\n")).toBe(true) },
  { name: "ch, typed as an alias", args: ["ch"], check: has("stderr", "null\n\nslack channel\n\nChannel commands\n\nCommands:\n  slack ch ls") },
  { name: "user without a subcommand", args: ["user"], check: has("stderr", "null") },
  { name: "schedule without a subcommand", args: ["schedule"], check: has("stderr", "null") },
  { name: "files without a subcommand", args: ["files"], check: has("stderr", "null") },
  { name: "channel with an unknown subcommand", args: ["channel", "bogus"], check: fails("Unknown argument: bogus") },
  { name: "todo without a subcommand", args: ["todo"], check: fails("Specify a todo subcommand (ls, set, flag, doctor)") },
  { name: "pinlog without a subcommand", args: ["pinlog"], check: fails("Pick one: ls | get | new | set | note") },
  { name: "alias without a subcommand", args: ["alias"], check: fails("alias needs a subcommand") },
  { name: "inbox without a subcommand", args: ["inbox"], check: fails("inbox needs a subcommand") },
  { name: "outbox without a subcommand", args: ["outbox"], check: fails("outbox needs a subcommand") },
  { name: "mytodo without a subcommand", args: ["mytodo"], check: fails("Specify a mytodo subcommand (ls)") },
  { name: "read --format with no such format", args: ["read", "#general", "--format", "xml"], check: fails("Invalid values:") },
  { name: "todo ls --state with no such state", args: ["todo", "ls", "--state", "closed"], check: fails("Argument: state, Given: \"closed\"") },
  { name: "todos (its $0) with an unknown option", args: ["todos", "--bogus"], check: fails("Unknown argument: bogus\n\nslack todos") },
  { name: "todos edit --todo --saved: conflicting options", args: ["todos", "edit", "x", "--todo", "--saved"], check: fails("Arguments todo and saved are mutually exclusive") },
  { name: "alias import without its options", args: ["alias", "import", "x"], check: fails("Missing required arguments: channel, lane-dir") },
  { name: "stream without --grep", args: ["stream"], check: fails("Missing required argument: grep") },
  { name: "send with an unknown option", args: ["send", "#general", "hi", "--bogus"], check: fails("Unknown argument: bogus") },
  { name: "the middleware's warning, then the usage error", args: ["search", "q", "--bogus"], ...LEGACY_TOKEN, check: all(has("stderr", "Warning: SLACK_MCP_XOXP_TOKEN"), has("stderr", "Unknown argument: bogus")) },
  { name: "a refusal comes before the usage error", args: ["send", "#general", "hi", "--bogus"], env: { SLACK_TOKEN: null, SLACK_BOT_TOKEN: "xoxb-exported" }, files: { ...PROFILES_FILE, ".slack-cli/workspace": "other" }, check: all(exits(2), has("stderr", "refusing to act as YOU")) },
  { name: "--to-string with no token: the middleware's error comes first", args: ["search", "q", "--to-string"], env: { SLACK_TOKEN: null }, check: has("stderr", "No Slack token found") },
]);

// ─────────────────────────────── slack @<who> ───────────────────────────────

parity("cli: the environment and files read before yargs", [
  { name: "a .env form only bun's own parser reads", args: ["--help"], files: { "work/.env": "X=$Y\nY=1\n" } },
  { name: "a dotenv file that is a directory", args: ["--help"], files: { ".config/slack-cli/.env/": "" } },
  // The home is USERPROFILE on Windows.
  { name: "HOME unset", args: ["--help"], env: { HOME: null }, skip: { win32: "libuv gives a child the parent's USERPROFILE where its environment has none" } },
  { name: "BUN_OPTIONS", args: ["--help"], env: { BUN_OPTIONS: "--smol" } },
  { name: "a bunfig.toml in the cwd", args: ["--help"], files: { "work/bunfig.toml": "" } },
  { name: "search -w twice", args: ["search", "q", "-w", "a", "-w", "b"] },
  { name: "search --workspace=-x", args: ["search", "q", "--workspace=-x"] },
]);

// yargs-parser's own check of the node version, which throws under bun with
// a stack trace: there is no yargs-parser here, so the variable means nothing.
native("cli: what only the TypeScript's runtime reads", [
  { name: "YARGS_MIN_NODE_VERSION", args: ["--help"], env: { YARGS_MIN_NODE_VERSION: "99" }, expect: (o) => { expect(o.exit).toBe(0); expect(o.stderr).toBe(""); expect(o.stdout).toContain("Commands:"); } },
]);

parity("cli: an identity, then the command line", [
  { name: "@bot --help", args: ["@ops-bot", "--help"], env: { OPS_TOKEN: "xoxb-ops" }, files: OPS_BOT, check: has("stdout", "slack <command>") },
  { name: "@bot search --help", args: ["@ops-bot", "search", "--help"], env: { OPS_TOKEN: "xoxb-ops" }, files: OPS_BOT, check: exits(0) },
  { name: "@bot with a usage error", args: ["@ops-bot", "search", "q", "--bogus"], env: { OPS_TOKEN: "xoxb-ops" }, files: OPS_BOT, check: fails("Unknown argument: bogus") },
  { name: "@bot without its positionals", args: ["@ops-bot", "thread"], env: { OPS_TOKEN: "xoxb-ops" }, files: OPS_BOT, check: fails("need at least 2") },
  { name: "@bot --version", args: ["@ops-bot", "--version"], env: { OPS_TOKEN: "xoxb-ops", ...WITH_ROOT }, mask: VERSION_RUNTIME, files: OPS_BOT, check: exits(0) },
  { name: "@unknown before --help: the identity's error first", args: ["@nobody", "--help"], files: OPS_BOT, check: all(exits(2), has("stderr", "unknown identity @nobody")) },
  { name: "@unknown, no identities at all", args: ["@alice", "--help"], check: exits(2) },
  { name: "@bot, a bad env: the identity's error before the usage error", args: ["@ops-bot", "search"], files: OPS_BOT, check: exits(2) },
  { name: "@bot: auth token prints the identity's token", args: ["@ops-bot", "auth", "token"], env: { OPS_TOKEN: "xoxb-ops", SLACK_TOKEN: null }, files: OPS_BOT, check: exits(0) },
  { name: "@bot: auth ls", args: ["@ops-bot", "auth", "ls"], env: { OPS_TOKEN: "xoxb-ops" }, files: { ...OPS_BOT, ...PROFILES_FILE }, check: exits(0) },
  { name: "a .env in the cwd, then --help", args: ["--help"], files: { "work/.env": "X=1\n" }, check: exits(0) },
  // Past the middleware and yargs, into the handler (stream's --grep, which
  // does not compile).
  { name: "a command's handler", args: ["stream", "-e", "("], check: fails("slack stream: Invalid regular expression: missing )") },
  { name: "an identity before a command's handler", args: ["@ops-bot", "stream", "-e", "("], env: { OPS_TOKEN: "xoxb-ops" }, files: OPS_BOT, check: fails("slack stream: Invalid regular expression: missing )") },
]);

// ─────────────────────────────── on a terminal ───────────────────────────────

onATerminal("cli: on a terminal", [
  { name: "terminal: --help", args: ["--help"], check: has("stdout", "slack <command>") },
  { name: "terminal: search --help", args: ["search", "--help"], check: exits(0) },
  { name: "terminal: a usage error is red", args: ["search"], check: has("stdout", "\x1b[31mNot enough non-option arguments") },
  { name: "terminal: an unknown argument", args: ["sent", "--bogus"], check: exits(1) },
  { name: "terminal: NO_COLOR=1", args: ["sent", "--bogus"], env: { NO_COLOR: "1" }, check: (o) => expect(o.stdout).not.toContain("\x1b[") },
  { name: "terminal: the message null is yellow", args: ["channel"], check: has("stdout", "\x1b[33mnull") },
  { name: "terminal: the message null, NO_COLOR=1", args: ["user"], env: { NO_COLOR: "1" }, check: has("stdout", "null\r\n") },
  { name: "terminal: the middleware's error, red", args: ["bogus"], env: { SLACK_TOKEN: null }, check: has("stdout", "\x1b[31mNo Slack token found") },
]);

// yargs wraps its help at the terminal's width when that is under 80
// columns (cliui; string-width measures CJK and emoji as two columns).
// PTY, with the terminal's size (its first argument) set in the child, once
// the terminal is its stdout, before the command starts.
const NARROW = PTY
  .replace("typed = json.loads(sys.argv[1])", "import fcntl, struct, termios\ncols = int(sys.argv.pop(1))\ntyped = json.loads(sys.argv[1])")
  .replace("    os.execvp(", "    fcntl.ioctl(1, termios.TIOCSWINSZ, struct.pack('HHHH', 24, cols, 0, 0))\n    os.execvp(");
const narrow = (impl: Impl, cols: number): Impl => ({ cmd: "python3", args: ["-I", "-B", "-c", NARROW, String(cols), "[]", impl.cmd, ...impl.args] });
const WIDTHS: (Case & { cols: number })[] = [
  ...[60, 79, 80, 120, 40, 20].map((cols) => ({ cols, name: `${cols} columns: --help`, args: ["--help"], check: has("stdout", "slack <command>") })),
  { cols: 60, name: "60 columns: a usage error", args: ["search"], check: has("stdout", "Not enough non-option arguments") },
  { cols: 50, name: "50 columns: tick --help (emoji in a description)", args: ["tick", "--help"], check: exits(0) },
  { cols: 45, name: "45 columns: ask --help", args: ["ask", "--help"], check: exits(0) },
  { cols: 60, name: "60 columns, in Japanese", args: ["--help"], env: { LANG: "ja_JP.UTF-8" }, check: has("stdout", "コマンド:") },
  { cols: 70, name: "70 columns, YARGS_DISABLE_WRAP", args: ["search", "--help"], env: { YARGS_DISABLE_WRAP: "1" }, check: exits(0) },
];
describe.skipIf(!ENABLED || SELF || !HAVE_PTY)("cli: terminal width", () => {
  for (const c of WIDTHS) {
    test(c.name, { timeout: 60_000 }, async () => {
      const tsOut = await run(narrow(TS_IMPL, c.cols), c);
      c.check?.(tsOut);
      const rsOut = await run(narrow(RS_IMPL, c.cols), c);
      same({ ...rsOut, stdout: terminalOutput(rsOut.stdout) }, { ...tsOut, stdout: terminalOutput(tsOut.stdout) });
    });
  }
});

// ─────────────────────────────── another language ───────────────────────────────

// yargs' locale: LC_ALL, then LC_MESSAGES, LANG, LANGUAGE (a dotenv file's
// too), `.`/`:` and what follows dropped; y18n's file for it, else for the
// language before `_`, else English.
parity("cli: help and usage errors in another language", [
  { name: "LANG=ja_JP.UTF-8 --help", args: ["--help"], env: { LANG: "ja_JP.UTF-8" }, check: has("stdout", "コマンド:") },
  { name: "LANG=ja_JP.UTF-8 search --help", args: ["search", "--help"], env: { LANG: "ja_JP.UTF-8" }, check: has("stdout", "位置:") },
  { name: "ja: not enough arguments", args: ["thread", "C00000001"], env: { LANG: "ja_JP.UTF-8" }, check: fails("オプションではない引数が 1 個では不足しています") },
  { name: "ja: an unknown argument, after the middleware", args: ["search", "q", "--bogus"], env: { LANG: "ja_JP.UTF-8" }, check: fails("未知の引数です: bogus") },
  { name: "ja: invalid values", args: ["read", "#general", "--format", "xml"], env: { LANG: "ja_JP.UTF-8" }, check: fails("不正な値です:") },
  { name: "ja: conflicting options", args: ["todos", "edit", "x", "--todo", "--saved"], env: { LANG: "ja_JP.UTF-8" }, check: fails("同時に指定できません") },
  { name: "ja: missing required arguments", args: ["alias", "import", "x"], env: { LANG: "ja_JP.UTF-8" }, check: fails("必須の引数が見つかりません") },
  { name: "ja: the message null", args: ["channel"], env: { LANG: "ja_JP.UTF-8" }, check: fails("null") },
  { name: "LC_ALL=zh_CN search", args: ["search"], env: { LC_ALL: "zh_CN" }, check: fails("缺少 non-option 参数") },
  { name: "zh_CN --help", args: ["--help"], env: { LC_ALL: "zh_CN.UTF-8" }, check: has("stdout", "命令：") },
  { name: "LANGUAGE=de --help", args: ["--help"], env: { LANGUAGE: "de" }, check: has("stdout", "Kommandos:") },
  { name: "de: unknown arguments", args: ["search", "q", "--a", "--b"], env: { LANGUAGE: "de:en" }, check: fails("Unbekannte Argumente: a, b") },
  { name: "LC_MESSAGES=pt_BR.UTF-8 over LANG", args: ["--help"], env: { LC_MESSAGES: "pt_BR.UTF-8", LANG: "en_US.UTF-8" }, check: exits(0) },
  { name: "LC_ALL over LANG", args: ["search"], env: { LC_ALL: "fr_FR.UTF-8", LANG: "ja_JP.UTF-8" }, check: exits(1) },
  { name: "LANG from a dotenv file", args: ["--help"], files: { ".config/slack-cli/.env": "LANG=fr_FR.UTF-8\n" }, check: exits(0) },
  { name: "a locale yargs has no file for: English", args: ["search"], env: { LANG: "xx_YY.UTF-8" }, check: fails("Not enough non-option arguments") },
  { name: "zh_HK: no file, nor zh", args: ["--help"], env: { LANG: "zh_HK.UTF-8" }, check: has("stdout", "Commands:") },
  { name: "uk_UA, a file of its own", args: ["--help"], env: { LANG: "uk_UA.UTF-8" }, check: exits(0) },
  { name: "pirate", args: ["search", "q", "--bogus"], env: { LANG: "pirate" }, check: exits(1) },
  { name: "he", args: ["thread", "--help"], env: { LANG: "he_IL.UTF-8" }, check: exits(0) },
  { name: "hi (combining marks)", args: ["--help"], env: { LANG: "hi_IN.UTF-8" }, check: exits(0) },
  { name: "th (combining marks)", args: ["todo", "ls", "--help"], env: { LANG: "th_TH.UTF-8" }, check: exits(0) },
  { name: "ko", args: ["ask", "--help"], env: { LANG: "ko_KR.UTF-8" }, check: exits(0) },
  { name: "ja: bare auth on stderr", args: ["auth"], env: { LANG: "ja_JP.UTF-8" }, check: all(exits(0), has("stderr", "コマンド:")) },
  { name: "YARGS_DISABLE_WRAP", args: ["--help"], env: { YARGS_DISABLE_WRAP: "1" }, check: exits(0) },
  { name: "YARGS_DISABLE_WRAP, a usage error", args: ["todo", "ls", "--state", "x"], env: { YARGS_DISABLE_WRAP: "1" }, check: exits(1) },
  { name: "YARGS_DISABLE_WRAP in Japanese", args: ["--help"], env: { YARGS_DISABLE_WRAP: "1", LANG: "ja_JP.UTF-8" }, check: exits(0) },
]);

// ─────────────────────────────── what yargs trips on ───────────────────────────────

parity("cli: yargs' own failures, hidden options, UTF-16 option words", [
  // yargs throws a TypeError building this help; main() prints its message.
  { name: "an unknown option that camel-cases to toString", args: ["sent", "--to-string"], check: fails("indexOf is not a function") },
  { name: "--help with it", args: ["search", "--help", "--value-of"], check: fails("indexOf is not a function") },
  { name: "before the middleware", args: ["search", "--to-string"], check: fails("Not enough non-option arguments") },
  { name: "in Japanese", args: ["sent", "--has-own-property"], env: { LANG: "ja_JP.UTF-8" }, check: fails("未知の引数です") },
  // Hidden options shown (`--undefined`, yargs' lost `--show-hidden`).
  { name: "todo ls --help --undefined", args: ["todo", "ls", "--help", "--undefined"], check: has("stdout", "--shared") },
  { name: "todo ls --undefined, a usage error", args: ["todo", "ls", "--undefined", "--zz"], check: fails("--shared") },
  // yargs-parser splits a short option word by UTF-16 code units.
  { name: "-😀: two lone surrogates", args: ["search", "q", "-😀"], check: fails("Unknown arguments: \uFFFD, \uFFFD") },
  { name: "-😀 takes the query as its value", args: ["search", "-😀", "q"], check: fails("Not enough non-option arguments") },
  { name: "--😀", args: ["search", "q", "--😀"], check: fails("Unknown argument: 😀") },
  { name: "-x😀", args: ["sent", "-x😀"], check: fails("Unknown argument: x") },
  { name: "-😀.x=1", args: ["sent", "-😀.x=1"], check: exits(1) },
  // Objects nested by dotted options inherit Object.prototype.
  { name: "--a.toString x", args: ["search", "q", "--a.toString", "x"], check: fails("Unknown argument: a") },
  { name: "--a.constructor.prototype x", args: ["sent", "--a.constructor.prototype", "x"], check: fails("Unknown argument: a") },
  { name: "--a.valueOf 1 (increment)", args: ["sent", "--a.valueOf", "1"], check: exits(1) },
]);
