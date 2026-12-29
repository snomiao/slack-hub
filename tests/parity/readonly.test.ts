// Parity: read-only workspaces (ts/readonly.ts, rs/src/readonly.rs). A profile
// with `"readonly": true` refuses every write command before any API call —
// whichever way the profile is selected — while reads keep working; `auth ls`
// marks it and `auth readonly <name> [--off]` sets and clears it.
//
// Every case runs the binary from a package root as npm installs it (no
// TypeScript to fall back on), so an outcome equal to the TypeScript's is the
// binary's own. The HTTP-layer allow-list behind the command check has its
// unit tests in tests/readonly.test.ts, rs/src/readonly.rs and rs/src/api.rs
// (an unknown method is refused before it is sent); rs/src/main.rs checks
// that every command the binary answers is classified.
import { rmSync } from "node:fs";
import { describe, expect } from "../harness.ts";
import {
  caseTest, ENABLED, RS_IMPL, SELF, TS_IMPL, all, dump, exits, has, modeIs, pkg, run, same,
  type Case, type Outcome,
} from "./runner.ts";

const PROFILES_JSON = ".config/slack-cli/profiles.json";
const STORE = {
  profiles: {
    acme: { token: "xoxp-acme-fake", team: "Acme", teamId: "T00000001", url: "https://acme.slack.com/", user: "alice", readonly: true },
    other: { token: "xoxp-other-fake", team: "Other", teamId: "T00000002", url: "https://other.slack.com/", user: "bob", note: "kept" },
  },
  users: { "alice@example.com": { cookie: "xoxd-fake" } },
};
const RO = { [PROFILES_JSON]: JSON.stringify(STORE, null, 2) };
const noEnvToken = { SLACK_TOKEN: null };

const nothingSent = (o: Outcome) => expect(o.requests).toEqual([]);
const refused = (what: string) => all(
  exits(1),
  has("stderr", `Error: workspace "acme" is read-only (profiles.json "readonly": true); refusing ${what}.`),
  nothingSent,
);

function readonlyParity(title: string, cases: Case[]): void {
  describe.skipIf(!ENABLED)(title, () => {
    for (const c of cases) {
      caseTest(c, 60_000, async () => {
        const tsOut = await run(TS_IMPL, c);
        c.check?.(tsOut);
        expect(tsOut.signal).toBeNull();
        const root = SELF ? undefined : pkg();
        try {
          const rsOut = await run(RS_IMPL, c, root ? { SLACK_HUB_PACKAGE_ROOT: root } : {});
          dump(c.name, { ts: tsOut, rs: rsOut });
          same(rsOut, tsOut);
        } finally {
          if (root) rmSync(root, { recursive: true, force: true });
        }
      });
    }
  });
}

const T = "#general:1700000000.000100";
/** Write commands, as typed after `-w acme`, and how each is named. */
const WRITES: [string[], string][] = [
  [["send", "#general", "hi"], "send"],
  [["send", "#general", "hi", "--code", "1a2b", "--as-bot"], "send"],
  [["reply", T, "hi"], "reply"],
  [["edit", T, "new"], "edit"],
  [["tick", T], "tick"],
  [["delete", T], "delete"],
  [["react", T, "eyes"], "react"],
  [["react", T, "eyes", "--remove"], "react"],
  [["upload", "#general", "a.txt"], "upload"],
  [["schedule", "send", "#general", "hi", "--at", "2030-01-01T09:00"], "schedule send"],
  [["schedule", "rm", "#general", "Q00000001"], "schedule rm"],
  [["channel", "create", "new-room"], "channel create"],
  [["ch", "invite", "#general", "@bob"], "ch invite"],
  [["channel", "rename", "#general", "lobby"], "channel rename"],
  [["drafts", "new", "#general", "hi"], "drafts new"],
  [["drafts", "edit", "Dr00000001", "new"], "drafts edit"],
  [["drafts", "save", "#general", "hi"], "drafts save"],
  [["drafts", "delete", "Dr00000001"], "drafts delete"],
  [["lists", "create", "Tasks"], "lists create"],
  [["lists", "add", "F00000001", "row"], "lists add"],
  [["lists", "set", "F00000001", "Rec00000001"], "lists set"],
  [["lists", "share", "F00000001"], "lists share"],
  [["pinlog", "new", "#general", "status"], "pinlog new"],
  [["pinlog", "set", "status", "green"], "pinlog set"],
  [["pinlog", "note", "status", "why"], "pinlog note"],
  [["pinlog", "pin", T], "pinlog pin"],
  [["todo", "set", T, "done"], "todo set"],
  [["todo", "flag", T, "urgent"], "todo flag"],
  [["todo", "doctor", "--fix"], "todo doctor"],
  [["todos", "add", T], "todos add"],
  [["todos", "done", T], "todos done"],
  [["todos", "edit", T, "--due", "2030-01-01"], "todos edit"],
  [["todos", "rm", T], "todos rm"],
  [["channels", "create", "new-room"], "channels create"],
  [["vote", T, "1"], "vote"],
  [["outbox", "flush"], "outbox flush"],
  [["inbox", "nudge", "--eyes"], "inbox nudge"],
  [["ask", "#general", "ok? @bob", "yes", "no"], "ask"],
  [["ask", "--pending", "--push"], "ask"],
  [["poll", "#general", "lunch?", "a", "b"], "poll"],
  [["agent", "status", "C00000001:1700000000.000100", "active"], "agent status"],
  [["agent", "run", "C00000001:1700000000.000100", "--", "true"], "agent run"],
];

readonlyParity("readonly: write commands are refused before any API call", [
  ...WRITES.map(([args, what]): Case => ({
    name: `-w acme ${args.join(" ")}`,
    args: ["-w", "acme", ...args],
    files: { ...RO, "work/a.txt": "x\n" },
    env: noEnvToken,
    check: refused(what),
  })),
]);

readonlyParity("readonly: however the profile is selected", [
  { name: "SLACK_WORKSPACE", args: ["send", "#general", "hi"], files: RO, env: { ...noEnvToken, SLACK_WORKSPACE: "acme" }, check: refused("send") },
  { name: "the local lockfile", args: ["send", "#general", "hi"], files: { ...RO, "work/.slack-cli/workspace": "acme\n" }, env: noEnvToken, check: refused("send") },
  { name: "the global lockfile", args: ["react", T, "eyes"], files: { ...RO, ".slack-cli/workspace": "acme\n" }, env: noEnvToken, check: refused("react") },
  { name: "SLACK_TOKEN holding the read-only profile's token", args: ["send", "#general", "hi"], files: RO, env: { SLACK_TOKEN: "xoxp-acme-fake" }, check: refused("send") },
  { name: "SLACK_TOKEN from an env file, the same token", args: ["delete", T], files: { ...RO, "work/.slack-hub/.env.local": "SLACK_TOKEN=xoxp-acme-fake\n" }, env: noEnvToken, check: refused("delete") },
  { name: "--as-bot (the bot token) is no way around it", args: ["-w", "acme", "send", "#general", "hi", "--as-bot"], files: RO, env: { ...noEnvToken, SLACK_BOT_TOKEN: "xoxb-fake" }, check: refused("send") },
  {
    name: "--async: refused, not queued", args: ["-w", "acme", "send", "#general", "hi", "--code", "1a2b", "--async"], files: RO, env: noEnvToken,
    check: all(refused("send --async"), (o) => expect(Object.keys(o.files).some((f) => f.includes("slack-post/jobs/") && f.endsWith(".json"))).toBe(false)),
  },
  { name: "missing positionals: yargs' usage error, which comes before the middleware", args: ["-w", "acme", "send"], files: RO, env: noEnvToken, check: all(exits(1), has("stderr", "Not enough non-option arguments"), nothingSent) },
  { name: "an unknown option: refused first (yargs' strict check comes after the middleware)", args: ["-w", "acme", "send", "#general", "hi", "--bogus"], files: RO, env: noEnvToken, check: refused("send") },
]);

readonlyParity("readonly: reads keep working, other workspaces write", [
  { name: "search on the read-only workspace", args: ["-w", "acme", "search", "deploy"], files: RO, env: noEnvToken, check: all(exits(0), (o) => expect(o.requests.length).toBeGreaterThan(0)) },
  { name: "ask --ls (the local log)", args: ["-w", "acme", "ask", "--ls"], files: RO, env: noEnvToken, check: exits(0) },
  { name: "ask --pending without --push", args: ["-w", "acme", "ask", "--pending"], files: RO, env: noEnvToken, check: exits(0) },
  { name: "inbox nudge without --eyes", args: ["-w", "acme", "inbox", "nudge"], files: RO, env: noEnvToken, check: exits(0) },
  { name: "another token in SLACK_TOKEN is not that profile", args: ["auth", "token"], files: RO, env: { SLACK_TOKEN: "xoxp-elsewhere-fake" }, check: has("stdout", "xoxp-elsewhere-fake") },
  {
    name: "a writable workspace still writes (the gate answers)", args: ["-w", "other", "react", "C00000001:1700000000.000100", "eyes"], files: RO, env: noEnvToken,
    check: (o) => expect(o.stderr).not.toContain("read-only"),
  },
]);

readonlyParity("auth ls / auth readonly", [
  { name: "auth ls marks the read-only workspace", args: ["auth", "ls"], files: RO, env: noEnvToken, check: has("stdout", "  acme  Acme  (alice)  https://acme.slack.com/  [read-only]") },
  { name: "auth ls with a hand-edited non-boolean flag (fails closed)", args: ["auth", "ls"], files: { [PROFILES_JSON]: JSON.stringify({ profiles: { acme: { ...STORE.profiles.acme, readonly: "yes" }, other: { ...STORE.profiles.other, readonly: false } } }) }, env: noEnvToken, check: has("stdout", "[read-only]") },
  {
    name: "auth readonly <name>: set, the rest kept, 0600", args: ["auth", "readonly", "other"], files: RO, modes: { [PROFILES_JSON]: 0o644 }, env: noEnvToken,
    check: all(exits(0), has("stdout", 'Workspace "other" is now read-only'), modeIs(PROFILES_JSON, "600"), (o) => {
      const s = JSON.parse(o.files[PROFILES_JSON]!);
      expect(s.profiles.other).toEqual({ ...STORE.profiles.other, readonly: true });
      expect(s.users).toEqual(STORE.users);
    }),
  },
  {
    name: "auth readonly <name> --off: cleared", args: ["auth", "readonly", "acme", "--off"], files: RO, env: noEnvToken,
    check: all(exits(0), has("stdout", 'Workspace "acme" is writable again'), modeIs(PROFILES_JSON, "600"), (o) => {
      const { readonly: _gone, ...rest } = STORE.profiles.acme;
      expect(JSON.parse(o.files[PROFILES_JSON]!).profiles.acme).toEqual(rest);
    }),
  },
  { name: "auth readonly on a read-only workspace itself works (not a Slack write)", args: ["-w", "acme", "auth", "readonly", "acme", "--off"], files: RO, env: noEnvToken, check: exits(0) },
  { name: "auth readonly: twice is the same", args: ["auth", "readonly", "acme"], files: RO, env: noEnvToken, check: exits(0) },
  { name: "auth readonly: a missing profile", args: ["auth", "readonly", "gone"], files: RO, env: noEnvToken, check: all(exits(1), has("stderr", "Profile not found: gone")) },
  { name: "auth readonly: no profiles.json", args: ["auth", "readonly", "gone"], env: noEnvToken, check: exits(1) },
  { name: "auth readonly: no name", args: ["auth", "readonly"], env: noEnvToken, check: exits(1) },
  { name: "auth readonly --help", args: ["auth", "readonly", "--help"], check: has("stdout", "--off") },
]);
