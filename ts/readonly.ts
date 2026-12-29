// Read-only workspaces: a profile in profiles.json with `"readonly": true`.
//
// Two layers, so a write command added later is refused without anyone
// remembering to list it:
//
// 1. The HTTP layer (ts/slack.ts) refuses every Web API method that is NOT on
//    READ_METHODS below, before the request goes out. An allow-list, not a
//    deny-list: a method nobody classified is a write until someone says so.
// 2. The global middleware (ts/cli.ts) refuses the known write commands
//    (readonlyRefusesCommand) before any API call at all, with the command's
//    own name in the message.
//
// There is no command-line escape: to write, clear the flag with
// `slack auth readonly <name> --off`. rs/src/readonly.rs is the same.

import { isReadMode, isWriteCommand } from "./botIntent.ts";

/** Web API methods that only read. Anything else is refused on a read-only
 *  workspace. `conversations.open` is here because reading a DM (`read @bob`)
 *  needs its channel id: it opens (or finds) the DM without posting anything. */
export const READ_METHODS: ReadonlySet<string> = new Set([
  "auth.test",
  "bots.info",
  "chat.getPermalink",
  "chat.scheduledMessages.list",
  "client.boot",
  "conversations.history",
  "conversations.info",
  "conversations.list",
  "conversations.members",
  "conversations.open",
  "conversations.replies",
  "drafts.list",
  "emoji.list",
  "files.info",
  "files.list",
  "lists.records.list",
  "pins.list",
  "reactions.get",
  "reactions.list",
  "saved.list",
  "search.all",
  "search.files",
  "search.messages",
  "slackLists.items.info",
  "slackLists.items.list",
  "team.info",
  "users.conversations",
  "users.getPresence",
  "users.info",
  "users.list",
  "users.lookupByEmail",
  "users.profile.get",
]);

/** Whether `method` (a `?query` is ignored) only reads. */
export function isReadMethod(method: string): boolean {
  return READ_METHODS.has(method.replace(/\?.*$/s, ""));
}

/** The one line a refusal prints. */
export function readonlyMessage(workspace: string, what: string): string {
  return `Error: workspace "${workspace}" is read-only (profiles.json "readonly": true); refusing ${what}.`;
}

export class ReadonlyError extends Error {
  workspace: string;
  what: string;
  constructor(workspace: string, what: string) {
    super(readonlyMessage(workspace, what));
    this.name = "ReadonlyError";
    this.workspace = workspace;
    this.what = what;
  }
}

let armed: string | undefined;
let exitOnRefusal = false;

/** Refuse writes from now on, for this read-only workspace. `exit`: a refusal
 *  prints its line and exits 1 at once (the CLI), so no handler's catch can
 *  swallow it and carry on; without it, ReadonlyError is thrown (tests). */
export function armReadonly(workspace: string, opts: { exit?: boolean } = {}): void {
  armed = workspace;
  exitOnRefusal = opts.exit === true;
}

export function disarmReadonly(): void {
  armed = undefined;
  exitOnRefusal = false;
}

/** The read-only workspace writes are refused for, if any. */
export function readonlyWorkspace(): string | undefined {
  return armed;
}

function refuse(workspace: string, what: string): never {
  if (exitOnRefusal) {
    console.error(readonlyMessage(workspace, what));
    process.exit(1);
  }
  throw new ReadonlyError(workspace, what);
}

/** Before a Web API request: refuse a method that is not a read. */
export function guardMethod(method: string): void {
  if (armed !== undefined && !isReadMethod(method)) refuse(armed, method.replace(/\?.*$/s, ""));
}

/** Before a request that is a write whatever it is called (the upload slot). */
export function guardWrite(what: string): void {
  if (armed !== undefined) refuse(armed, what);
}

/** Write commands beyond ts/botIntent.ts WRITES, as `argv._` spells them:
 *  ones that act as the bot (agent) or write only with a flag. */
const EXTRA_WRITES = new Set(["agent run", "agent status"]);

/** Whether the command in `path` (`argv._`) writes to Slack: refused up
 *  front on a read-only workspace. `inbox nudge` reads unless --eyes;
 *  `todo doctor` writes with --fix; `ask --ls` / `ask --pending` (no --push)
 *  only read. */
export function readonlyRefusesCommand(path: (string | number)[], argv: Record<string, unknown>): boolean {
  const [a = "", b = ""] = path.map(String);
  const two = `${a} ${b}`;
  if (two === "inbox nudge") return argv.eyes === true;
  if (two === "todo doctor") return argv.fix === true;
  if (EXTRA_WRITES.has(two)) return true;
  return isWriteCommand(path) && !isReadMode(path, argv);
}

/** How a refused command is named: `argv._` as typed, up to two words. */
export function commandLabel(path: (string | number)[]): string {
  return path.slice(0, 2).map(String).join(" ");
}

/** `--async` queues a command before yargs parses it (ts/cli.ts main()): the
 *  same decision from the raw arguments — `-w`/`--workspace` (its value),
 *  the first two words that are not options, and the flags that make a mode
 *  a write or a read. Anything it misses is still refused by the worker's own
 *  run of the command. */
export function rawCommand(args: string[]): { workspace: string | undefined; path: string[]; flags: Record<string, unknown> } {
  let workspace: string | undefined;
  const words: string[] = [];
  const flags: Record<string, unknown> = {};
  for (let i = 0; i < args.length; i++) {
    const a = args[i]!;
    if (a === "--") break;
    if (a === "-w" || a === "--workspace") { workspace = args[++i]; continue; }
    if (a.startsWith("--workspace=")) { workspace = a.slice("--workspace=".length); continue; }
    if (a.startsWith("-w") && !a.startsWith("--")) { workspace = a.slice(2).replace(/^=/, ""); continue; }
    if (a.startsWith("-")) {
      const name = a.replace(/^-+/, "").replace(/=.*$/s, "");
      if (["eyes", "fix", "ls", "pending", "push"].includes(name)) flags[name] = true;
      continue;
    }
    words.push(a);
  }
  return { workspace, path: words.slice(0, 2), flags };
}
