// ts/cli.ts and the update check (README "Updates"): the background check
// main() starts, its notice, and `slack upgrade`. What updates.mjs decides on
// its own (versions, layouts, the state file) is the copied template's and
// is not repeated here; tests/parity/updates.test.ts has the same for the
// binary. A stand-in registry answers, and the package managers only write
// down how they were called: nothing is installed and nothing reaches npm.
import { existsSync, readFileSync, rmSync } from "node:fs";
import { join } from "node:path";
import { readState, writeState } from "../updates.mjs";
import { afterAll, beforeAll, describe, expect, test } from "./harness.ts";
import {
  BUN, HAVE_PTY, LATEST, ROOT, VERSION, bunGlobalInstall, checkedState, cleanEnv, fakeManagers, noticeText, onATerminal,
  runCommand, startRegistry, stateFileIn, tempBase, until, type Registry,
} from "./updates-harness.ts";

const CHECKOUT_ENTRY = join(ROOT, "ts", "cli.ts");
let registry: Registry;
const bases: string[] = [];
beforeAll(async () => {
  registry = await startRegistry();
});
afterAll(async () => {
  await registry.close();
  for (const b of bases) rmSync(b, { recursive: true, force: true });
});
const fresh = (): string => {
  const b = tempBase();
  bases.push(b);
  return b;
};

/** The package managers here are shell scripts. */
const UNIX = process.platform !== "win32";
/** The switches that turn every update off: no check, no state, no notice. */
const OFF: Record<string, string>[] = [{ CI: "true" }, { SLACK_HUB_UPDATES: "off" }, { NO_UPDATE_NOTIFIER: "1" }, { SLACK_HUB_NO_UPDATE_NOTIFIER: "1" }];

describe.skipIf(!UNIX)("slack upgrade (ts/cli.ts)", () => {
  test("--check reports the latest version of the registry npm_config_registry names", { timeout: 30_000 }, async () => {
    const b = fresh();
    const r = await runCommand(BUN, [CHECKOUT_ENTRY, "upgrade", "--check"], cleanEnv(b, registry.url), b);
    expect(r.stdout).toBe(`slack-hub ${LATEST} is available (this is ${VERSION}).\nUpdate it where it was installed (a checkout).\n`);
    expect(r.status).toBe(0);
    expect(readState(stateFileIn(b)).latest).toBe(LATEST);
  });

  test("--check with CI=true still asks: the user did", { timeout: 30_000 }, async () => {
    const b = fresh();
    const r = await runCommand(BUN, [CHECKOUT_ENTRY, "upgrade", "--check"], cleanEnv(b, registry.url, { CI: "true" }), b);
    expect(r.stdout).toContain(`slack-hub ${LATEST} is available`);
    expect(r.status).toBe(0);
  });

  test("installs with the package manager that installed this copy, and starts no check of its own", { timeout: 30_000 }, async () => {
    const b = fresh();
    const root = bunGlobalInstall(b);
    const { bin, log } = fakeManagers(b);
    const r = await runCommand(BUN, [join(root, "ts", "cli.ts"), "upgrade"], cleanEnv(b, registry.url, {}, bin), b);
    expect(r.stderr).toContain("Running: bun add -g slack-hub@latest");
    expect(r.status).toBe(0);
    expect(readState(stateFileIn(b)).installed).toBe(LATEST);
    // A background check would install as well, at the same time.
    await new Promise((r) => setTimeout(r, 2000));
    expect(readFileSync(log, "utf8")).toBe("bun add -g slack-hub@latest\n");
  });

  test("--to takes a version or a dist-tag, nothing else", { timeout: 30_000 }, async () => {
    const b = fresh();
    const root = bunGlobalInstall(b);
    const { bin, log } = fakeManagers(b);
    const r = await runCommand(BUN, [join(root, "ts", "cli.ts"), "upgrade", "--to", "1.0.0;true"], cleanEnv(b, registry.url, {}, bin), b);
    expect(r.stderr).toContain("--to takes a version or a dist-tag");
    expect(r.status).toBe(2);
    expect(existsSync(log)).toBe(false);
  });

  for (const args of [["--help"], ["-h"], ["help"], ["--check", "--help"], ["--to", "1.2.3", "--help"]]) {
    test(`upgrade ${args.join(" ")}: the usage; nothing is asked or installed`, { timeout: 30_000 }, async () => {
      const b = fresh();
      const root = bunGlobalInstall(b);
      const { bin, log } = fakeManagers(b);
      const r = await runCommand(BUN, [join(root, "ts", "cli.ts"), "upgrade", ...args], cleanEnv(b, registry.url, {}, bin), b);
      expect(r.status).toBe(0);
      expect(r.stdout.startsWith("slack upgrade\n\nUpdate slack-hub with the package manager that installed it\n")).toBe(true);
      expect(r.stderr).toBe("");
      // A check writes the state first: none was made.
      expect(existsSync(stateFileIn(b))).toBe(false);
      expect(existsSync(log)).toBe(false);
    });
  }
});

describe.skipIf(!UNIX)("the background check (ts/cli.ts)", () => {
  test("a global install is checked once a day, and the newer version installed with its manager (level auto)", { timeout: 40_000 }, async () => {
    const b = fresh();
    const root = bunGlobalInstall(b);
    const { bin, log } = fakeManagers(b);
    const env = cleanEnv(b, registry.url, {}, bin);
    const r = await runCommand(BUN, [join(root, "ts", "cli.ts"), "--version"], env, b);
    expect(r.status).toBe(0);
    expect(r.stdout.startsWith(`${VERSION} (bun, `)).toBe(true);
    expect(r.stderr).toBe("");
    expect(await until(() => readState(stateFileIn(b)).installed === LATEST)).toBe(true);
    expect(readFileSync(log, "utf8")).toBe(`bun add -g slack-hub@${LATEST}\n`);
    const state = readState(stateFileIn(b));
    expect(state.latest).toBe(LATEST);
    expect(state.command).toBe("bun add -g slack-hub@latest");
    // Not again the same day.
    await runCommand(BUN, [join(root, "ts", "cli.ts"), "--version"], env, b);
    expect(readState(stateFileIn(b)).attempted).toBe(state.attempted);
  });

  test("SLACK_HUB_UPDATES=notify checks but installs nothing", { timeout: 40_000 }, async () => {
    const b = fresh();
    const root = bunGlobalInstall(b);
    const { bin, log } = fakeManagers(b);
    const r = await runCommand(BUN, [join(root, "ts", "cli.ts"), "--version"], cleanEnv(b, registry.url, { SLACK_HUB_UPDATES: "notify" }, bin), b);
    expect(r.status).toBe(0);
    expect(await until(() => readState(stateFileIn(b)).latest === LATEST)).toBe(true);
    expect(readState(stateFileIn(b)).installed).toBeUndefined();
    expect(existsSync(log)).toBe(false);
  });

  test("a checkout is never checked", { timeout: 30_000 }, async () => {
    const b = fresh();
    const r = await runCommand(BUN, [CHECKOUT_ENTRY, "--version"], cleanEnv(b, registry.url), b);
    expect(r.status).toBe(0);
    expect(existsSync(stateFileIn(b))).toBe(false);
  });

  for (const off of OFF) {
    test(`${Object.keys(off)[0]}: no check starts, no state is written, nothing is printed`, { timeout: 30_000 }, async () => {
      const b = fresh();
      const root = bunGlobalInstall(b);
      const { bin, log } = fakeManagers(b);
      const r = await runCommand(BUN, [join(root, "ts", "cli.ts"), "--version"], cleanEnv(b, registry.url, off, bin), b);
      expect(r.status).toBe(0);
      expect(r.stderr).toBe("");
      // The state is written before a check starts, so it would be there by now.
      expect(existsSync(stateFileIn(b))).toBe(false);
      expect(existsSync(log)).toBe(false);
    });
  }
});

describe.skipIf(!HAVE_PTY)("the notice (ts/cli.ts, on a terminal)", () => {
  test("after the command's output, once per check", { timeout: 30_000 }, async () => {
    const b = fresh();
    const root = bunGlobalInstall(b);
    const at = Date.now();
    writeState(stateFileIn(b), checkedState(at));
    const env = cleanEnv(b, registry.url);
    const first = await onATerminal(BUN, [join(root, "ts", "cli.ts"), "--version"], env, b);
    expect(first.status).toBe(0);
    expect(first.stdout.startsWith(`${VERSION} (bun, `)).toBe(true);
    expect(first.stdout.endsWith(`)\n${noticeText(VERSION)}`)).toBe(true);
    expect(readState(stateFileIn(b)).notified).toBe(String(at));
    const second = await onATerminal(BUN, [join(root, "ts", "cli.ts"), "--version"], env, b);
    expect(second.status).toBe(0);
    expect(second.stdout).not.toContain("is available");
  });

  test("not when stderr is not a terminal", { timeout: 30_000 }, async () => {
    const b = fresh();
    const root = bunGlobalInstall(b);
    writeState(stateFileIn(b), checkedState(Date.now()));
    const r = await runCommand(BUN, [join(root, "ts", "cli.ts"), "--version"], cleanEnv(b, registry.url), b);
    expect(r.stderr).toBe("");
    expect(readState(stateFileIn(b)).notified).toBeUndefined();
  });

  for (const off of OFF) {
    test(`${Object.keys(off)[0]}: no notice`, { timeout: 30_000 }, async () => {
      const b = fresh();
      const root = bunGlobalInstall(b);
      const state = checkedState(Date.now());
      writeState(stateFileIn(b), state);
      const r = await onATerminal(BUN, [join(root, "ts", "cli.ts"), "--version"], cleanEnv(b, registry.url, off), b);
      expect(r.status).toBe(0);
      expect(r.stdout).not.toContain("is available");
      expect(readState(stateFileIn(b))).toEqual(state);
    });
  }
});
