// `slack auth ls` and its aliases `list` and `status`: every other `ls` in the
// CLI also answers to `list`, and `auth list` used to fail with
// "Unknown argument: list".
import { afterEach, beforeEach, expect, test } from "./harness.ts";
import { spawnSync } from "node:child_process";
import { mkdtempSync, mkdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const entry = new URL("../ts/cli.ts", import.meta.url).pathname;
let testDir: string;

beforeEach(() => { testDir = mkdtempSync(join(tmpdir(), "slack-auth-ls-")); });
afterEach(() => { rmSync(testDir, { recursive: true, force: true }); });

function run(...args: string[]) {
  const env = Object.fromEntries(Object.entries(process.env).filter(([key]) => !key.startsWith("SLACK_")));
  return spawnSync("bun", [entry, "auth", ...args], {
    cwd: testDir,
    env: { ...env, HOME: testDir, SLACK_API_BASE: "http://127.0.0.1:1" },
    encoding: "utf8",
    timeout: 10000,
  });
}

function profiles() {
  const dir = join(testDir, ".config", "slack-cli");
  mkdirSync(dir, { recursive: true });
  writeFileSync(join(dir, "profiles.json"), JSON.stringify({ profiles: {
    acme: { token: "xoxp-fake-acme", team: "Acme", user: "alice", url: "https://acme.slack.com/" },
    nouser: { token: "xoxp-fake-nouser", team: "Beta", user: "", url: "https://beta.slack.com/" },
  } }));
  mkdirSync(join(testDir, ".slack-cli"));
  writeFileSync(join(testDir, ".slack-cli", "workspace"), "acme\n");
}

const LISTING = "* acme  Acme  (alice)  https://acme.slack.com/\n  nouser  Beta  https://beta.slack.com/\n";

test.each(["ls", "list", "status"])("auth %s lists the workspaces", (cmd) => {
  profiles();
  const result = run(cmd);
  expect(result.stderr).toBe("");
  expect(result.status).toBe(0);
  expect(result.stdout).toBe(LISTING);
});

test("auth list with nothing configured", () => {
  const result = run("list");
  expect(result.status).toBe(0);
  expect(result.stdout).toBe("No workspaces configured. Run: slack auth login\n");
});

test("auth --help names list as an alias of ls", () => {
  const result = run("--help");
  expect(result.status).toBe(0);
  expect(result.stdout).toMatch(/slack auth ls\s+Show auth status\s+\[aliases: list, status\]/);
});
