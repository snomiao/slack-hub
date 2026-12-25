// Run the real CLI from synthetic global layouts. No installs or Slack calls.
import { afterAll, beforeAll, describe, expect, test } from "./harness.ts";
import { copyFileSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { spawnSync } from "node:child_process";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = join(dirname(fileURLToPath(import.meta.url)), "..");
let base: string;
beforeAll(() => { base = mkdtempSync(join(tmpdir(), "brand-cli-")); });
afterAll(() => { rmSync(base, { recursive: true, force: true }); });

function packageAt(root: string, name = "slack-term"): void {
  mkdirSync(join(root, "ts"), { recursive: true });
  const pkg = JSON.parse(readFileSync(join(ROOT, "package.json"), "utf8")) as Record<string, unknown>;
  writeFileSync(join(root, "package.json"), JSON.stringify({ ...pkg, name }));
  // Copy the entry so its own module URL describes the installed package.
  // Other modules stay shared; the test executes the current CLI and helper.
  for (const file of readdirSync(join(ROOT, "ts"))) {
    if (file === "cli.ts") copyFileSync(join(ROOT, "ts", file), join(root, "ts", file));
    else symlinkSync(join(ROOT, "ts", file), join(root, "ts", file));
  }
  // The update check ts/cli.ts imports, at the package root as published.
  for (const file of ["updates.mjs", "update-guard.mjs"]) copyFileSync(join(ROOT, file), join(root, file));
  symlinkSync(join(ROOT, "node_modules"), join(root, "node_modules"), "dir");
}

function version(entry: string, home: string, extra: Record<string, string> = {}): { status: number | null; stdout: string; stderr: string } {
  const cwd = join(home, "work");
  mkdirSync(cwd, { recursive: true });
  const result = spawnSync("bun", [entry, "--version"], { cwd, encoding: "utf8", env: {
    PATH: process.env.PATH ?? "", HOME: home, BUN_RUNTIME_TRANSPILER_CACHE_PATH: join(base, "cache"), ...extra,
  } });
  return { status: result.status, stdout: result.stdout, stderr: result.stderr };
}

describe("installed migration notice (real CLI)", () => {
  test("Bun global path overrides an npm caller and leaves version stdout clean", () => {
    const home = join(base, "bun-home");
    const root = join(home, ".bun", "install", "global", "node_modules", "slack-term");
    packageAt(root);
    const result = version(join(root, "ts", "cli.ts"), home, { npm_config_user_agent: "npm/11.0.0" });
    expect(result.status).toBe(0);
    const packageVersion = JSON.parse(readFileSync(join(ROOT, "package.json"), "utf8")).version;
    expect(result.stdout.trim()).toBe(`${packageVersion} (bun, release)`);
    expect(result.stderr).toContain("bun remove -g slack-term && bun add -g slack-hub");
    expect(result.stderr).not.toContain("npm uninstall");
  });

  test("pnpm store symlinks still identify pnpm without guessing global scope", () => {
    const home = join(base, "pnpm-home");
    const pnpm = join(home, "tools");
    const root = join(pnpm, "store", "v11", "links", "@", "slack-term", "1.0.0", "hash", "node_modules", "slack-term");
    packageAt(root);
    const alias = join(pnpm, "global", "v11", "hash", "node_modules", "slack-term");
    mkdirSync(dirname(alias), { recursive: true });
    symlinkSync(root, alias, "dir");
    const result = version(join(alias, "ts", "cli.ts"), home, { PNPM_HOME: pnpm });
    expect(result.status).toBe(0);
    expect(result.stderr).toContain("use pnpm to replace slack-term with slack-hub");
    expect(result.stderr).not.toContain("npm uninstall");
  });

  test("npm global packages run by Bun still get npm instructions", () => {
    const home = join(base, "npm-home");
    const root = join(home, "prefix", "lib", "node_modules", "slack-term");
    packageAt(root);
    const result = version(join(root, "ts", "cli.ts"), home, { BUN_INSTALL: join(home, ".bun") });
    expect(result.status).toBe(0);
    expect(result.stderr).toContain("npm uninstall -g slack-term && npm install -g slack-hub");
  });

  test("the new-name linked checkout has no deprecated-name notice", () => {
    const home = join(base, "linked-home");
    const root = join(home, "checkout");
    packageAt(root, "slack-hub");
    const result = version(join(root, "ts", "cli.ts"), home);
    expect(result.status).toBe(0);
    expect(result.stderr).not.toContain("[deprecated]");
  });
});
