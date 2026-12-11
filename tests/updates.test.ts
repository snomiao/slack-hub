// ts/cli.ts and the update check (README "Updates"): the background check
// main() starts, its notice, and `slack upgrade`. What updates.mjs decides on
// its own (versions, layouts, the state file) is the copied template's and
// is not repeated here; tests/parity/updates.test.ts has the same for the
// binary. A stand-in registry answers, and the package managers only write
// down how they were called: nothing is installed and nothing reaches npm.
import { existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { basename, dirname, join } from "node:path";
import { readState, writeState } from "../updates.mjs";
import { afterAll, beforeAll, describe, expect, test } from "./harness.ts";
import {
  BUN, HAVE_PTY, LATEST, ROOT, VERSION, bunGlobalInstall, checkedState, cleanEnv, fakeManagers, noticeText, onATerminal,
  runCommand, startRegistry, stateFileOf, stateFilesIn, tempBase, until, type Registry,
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
const OFF: Record<string, string>[] = [{ CI: "true" }, { SLACK_HUB_UPDATES: "off" }, { NO_UPDATE_NOTIFIER: "1" }, { SLACK_HUB_NO_UPDATE_NOTIFIER: "1" }, { SUDO_USER: "alice" }];

describe.skipIf(!UNIX)("slack upgrade (ts/cli.ts)", () => {
  test("--check reports the latest version of the registry npm_config_registry names", { timeout: 30_000 }, async () => {
    const b = fresh();
    const r = await runCommand(BUN, [CHECKOUT_ENTRY, "upgrade", "--check"], cleanEnv(b, registry.url), b);
    expect(r.stdout).toBe(`slack-hub ${LATEST} is available (this is ${VERSION}).\nUpdate it where it was installed (a checkout).\n`);
    expect(r.status).toBe(0);
    expect(readState(stateFileOf(b, ROOT)).latest).toBe(LATEST);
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
    const { bin, log, seen } = fakeManagers(b);
    const r = await runCommand(BUN, [join(root, "ts", "cli.ts"), "upgrade"], cleanEnv(b, registry.url, { SLACK_TOKEN: "from-the-shell" }, bin), b);
    expect(r.stderr).toContain("Running: bun add -g slack-hub@latest");
    expect(r.status).toBe(0);
    expect(readState(stateFileOf(b, root)).installed).toBe(LATEST);
    // The install runs in the state's directory, without the Slack token.
    expect(readFileSync(seen, "utf8")).toBe(`${dirname(stateFileOf(b, root))} SLACK_TOKEN=unset\n`);
    // A background check would install as well, at the same time.
    await new Promise((r) => setTimeout(r, 2000));
    expect(readFileSync(log, "utf8")).toBe("bun add -g slack-hub@latest\n");
  });

  test("waits for a background install that holds the install lock", { timeout: 60_000 }, async () => {
    const b = fresh();
    const root = bunGlobalInstall(b);
    const { bin, log } = fakeManagers(b);
    const lock = `${stateFileOf(b, root)}.install-lock`;
    mkdirSync(dirname(lock), { recursive: true });
    writeFileSync(lock, "");
    // The background install ends once upgrade has said it waits for it.
    const r = await runCommand(BUN, [join(root, "ts", "cli.ts"), "upgrade"], cleanEnv(b, registry.url, {}, bin), b, (text) => {
      if (text.includes("waiting for it")) rmSync(lock, { force: true });
    });
    expect(r.stderr).toContain("slack-hub upgrade: an update is being installed in the background; waiting for it");
    expect(r.stderr).toContain("Running: bun add -g slack-hub@latest");
    expect(r.status).toBe(0);
    expect(readFileSync(log, "utf8")).toBe("bun add -g slack-hub@latest\n");
    expect(existsSync(lock)).toBe(false);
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
      expect(stateFilesIn(b)).toEqual([]);
      expect(existsSync(log)).toBe(false);
    });
  }
});

describe.skipIf(!UNIX)("the background check (ts/cli.ts)", () => {
  test("a global install is checked once a day, and the newer version installed with its manager (level auto)", { timeout: 40_000 }, async () => {
    const b = fresh();
    const root = bunGlobalInstall(b);
    const { bin, log, seen } = fakeManagers(b);
    // A project's .env, which bun loads from the working directory.
    writeFileSync(join(b, ".env"), "SLACK_TOKEN=from-the-project-env\n");
    const env = cleanEnv(b, registry.url, {}, bin);
    const r = await runCommand(BUN, [join(root, "ts", "cli.ts"), "--version"], env, b);
    expect(r.status).toBe(0);
    expect(r.stdout.startsWith(`${VERSION} (bun, `)).toBe(true);
    expect(r.stderr).toBe("");
    const file = stateFileOf(b, root);
    expect(await until(() => readState(file).installed === LATEST)).toBe(true);
    expect(readFileSync(log, "utf8")).toBe(`bun add -g slack-hub@${LATEST}\n`);
    // The check and its install run in the state's directory, and the
    // project's .env does not reach them.
    expect(readFileSync(seen, "utf8")).toBe(`${dirname(file)} SLACK_TOKEN=unset\n`);
    const state = readState(file);
    expect(state.latest).toBe(LATEST);
    expect(state.command).toBe("bun add -g slack-hub@latest");
    // One state, this copy's.
    expect(stateFilesIn(b)).toEqual([basename(file)]);
    // Not again the same day.
    await runCommand(BUN, [join(root, "ts", "cli.ts"), "--version"], env, b);
    expect(readState(file).attempted).toBe(state.attempted);
  });

  test("SLACK_HUB_UPDATES=notify checks but installs nothing", { timeout: 40_000 }, async () => {
    const b = fresh();
    const root = bunGlobalInstall(b);
    const { bin, log } = fakeManagers(b);
    const r = await runCommand(BUN, [join(root, "ts", "cli.ts"), "--version"], cleanEnv(b, registry.url, { SLACK_HUB_UPDATES: "notify" }, bin), b);
    expect(r.status).toBe(0);
    expect(await until(() => readState(stateFileOf(b, root)).latest === LATEST)).toBe(true);
    expect(readState(stateFileOf(b, root)).installed).toBeUndefined();
    expect(existsSync(log)).toBe(false);
  });

  test("a checkout is never checked", { timeout: 30_000 }, async () => {
    const b = fresh();
    const r = await runCommand(BUN, [CHECKOUT_ENTRY, "--version"], cleanEnv(b, registry.url), b);
    expect(r.status).toBe(0);
    expect(stateFilesIn(b)).toEqual([]);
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
      expect(stateFilesIn(b)).toEqual([]);
      expect(existsSync(log)).toBe(false);
    });
  }
});

describe.skipIf(!HAVE_PTY)("the notice (ts/cli.ts, on a terminal)", () => {
  test("after the command's output, once per check", { timeout: 30_000 }, async () => {
    const b = fresh();
    const root = bunGlobalInstall(b);
    const at = Date.now();
    writeState(stateFileOf(b, root), checkedState(at));
    const env = cleanEnv(b, registry.url);
    const first = await onATerminal(BUN, [join(root, "ts", "cli.ts"), "--version"], env, b);
    expect(first.status).toBe(0);
    expect(first.stdout.startsWith(`${VERSION} (bun, `)).toBe(true);
    expect(first.stdout.endsWith(`)\n${noticeText(VERSION)}`)).toBe(true);
    expect(readState(stateFileOf(b, root)).notified).toBe(String(at));
    const second = await onATerminal(BUN, [join(root, "ts", "cli.ts"), "--version"], env, b);
    expect(second.status).toBe(0);
    expect(second.stdout).not.toContain("is available");
  });

  test("not when stderr is not a terminal", { timeout: 30_000 }, async () => {
    const b = fresh();
    const root = bunGlobalInstall(b);
    writeState(stateFileOf(b, root), checkedState(Date.now()));
    const r = await runCommand(BUN, [join(root, "ts", "cli.ts"), "--version"], cleanEnv(b, registry.url), b);
    expect(r.stderr).toBe("");
    expect(readState(stateFileOf(b, root)).notified).toBeUndefined();
  });

  test("another copy's state is not this one's", { timeout: 30_000 }, async () => {
    const b = fresh();
    const root = bunGlobalInstall(b);
    const at = Date.now();
    // This copy checked just now and found nothing newer; a check of the
    // checkout found 9.9.9. That says nothing about this copy.
    writeState(stateFileOf(b, root), { ...checkedState(at), latest: VERSION });
    writeState(stateFileOf(b, ROOT), checkedState(at));
    const r = await onATerminal(BUN, [join(root, "ts", "cli.ts"), "--version"], cleanEnv(b, registry.url), b);
    expect(r.status).toBe(0);
    expect(r.stdout).not.toContain("is available");
  });

  for (const off of OFF) {
    test(`${Object.keys(off)[0]}: no notice`, { timeout: 30_000 }, async () => {
      const b = fresh();
      const root = bunGlobalInstall(b);
      const state = checkedState(Date.now());
      writeState(stateFileOf(b, root), state);
      const r = await onATerminal(BUN, [join(root, "ts", "cli.ts"), "--version"], cleanEnv(b, registry.url, off), b);
      expect(r.status).toBe(0);
      expect(r.stdout).not.toContain("is available");
      expect(readState(stateFileOf(b, root))).toEqual(state);
      expect(stateFilesIn(b)).toEqual([basename(stateFileOf(b, root))]);
    });
  }
});
