// The binary and the update check (README "Updates", rs/src/update_check.rs):
// the check main() starts before anything is answered or handed back, the
// notice `out::exit` prints, and `slack upgrade`, answered before anything
// parses the command line, unless yargs has to answer it (help, usage
// errors). tests/updates.test.ts has the same for ts/cli.ts. A stand-in
// registry answers, and the package managers only write down how they were
// called: nothing is installed, nothing reaches npm.
import { existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { basename, dirname } from "node:path";
import { readState, writeState } from "../../updates.mjs";
import { afterAll, beforeAll, describe, expect, test } from "../harness.ts";
import {
  HAVE_PTY, LATEST, LEVELS, PLATFORM, ROOT, VERSION, bunGlobalInstall, checkedState, cleanEnv, fakeManagers, nativeInstall, noticeText, observeUpgradeAuth, onATerminal,
  platformPackage, projectNpmToken, runCommand, startRegistry, stateFileOf, stateFilesIn, tempBase, until, type Registry,
} from "../updates-harness.ts";
import { ENABLED, RUST_BIN, SELF, all, exits, has, parity } from "./runner.ts";

const TRACE = { RUSTIFY_HANDBACK_TRACE: "1" };
const HANDED_BACK = "rustify: handed back to the JavaScript";
const OFF: Record<string, string>[] = [{ CI: "true" }, { SLACK_HUB_UPDATES: "off" }, { NO_UPDATE_NOTIFIER: "1" }, { SLACK_HUB_NO_UPDATE_NOTIFIER: "1" }, { SUDO_USER: "alice" }];
/** The notice, for whichever version the binary was built as. */
const NOTICE = new RegExp(`slack-hub ${LATEST.replaceAll(".", "\\.")} is available \\(this is [^)]+\\)\\. Update: bun add -g slack-hub@latest\\n\\(SLACK_HUB_UPDATES=off turns these notices off\\.\\)\\n`, "g");

describe.skipIf(!ENABLED || SELF || process.platform === "win32")("the binary's update check", () => {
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

  test("slack upgrade --check reports the registry's latest version, natively", { timeout: 30_000 }, async () => {
    const b = fresh();
    const r = await runCommand(RUST_BIN, ["upgrade", "--check"], cleanEnv(b, registry.url, { ...TRACE, SLACK_HUB_PACKAGE_ROOT: ROOT }), b);
    expect(r.stderr).not.toContain(HANDED_BACK);
    expect(r.stdout).toMatch(/^slack-hub 9\.9\.9 is available \(this is [^)]+\)\.\nUpdate it where it was installed \(a checkout\)\.\n$/);
    expect(r.status).toBe(0);
    expect(registry.seen).toContain("/slack-hub/latest");
  });

  test("the native check-only helper runs without npm sign-in settings", { timeout: 30_000 }, async () => {
    const b = fresh();
    const root = bunGlobalInstall(b, false);
    const { bin, log } = fakeManagers(b);
    const auth = observeUpgradeAuth(b, root);
    const env = cleanEnv(b, registry.url, { ...TRACE, SLACK_HUB_PACKAGE_ROOT: root, NPM_TOKEN: "from-shell" }, bin);
    const result = await runCommand(RUST_BIN, ["upgrade", "--check"], env, b);
    expect(result.status).toBe(0);
    expect(result.stderr).not.toContain(HANDED_BACK);
    expect(auth()).toBe("absent");
    expect(existsSync(log)).toBe(false);
    expect((await runCommand(RUST_BIN, ["upgrade"], env, b)).status).toBe(0);
    expect(auth()).toBe("present");
  });

  test("slack upgrade installs with the package manager that installed this copy", { timeout: 30_000 }, async () => {
    const b = fresh();
    const root = bunGlobalInstall(b, false);
    platformPackage(root);
    const { bin, log, seen } = fakeManagers(b);
    const r = await runCommand(RUST_BIN, ["upgrade"], cleanEnv(b, registry.url, { ...TRACE, SLACK_HUB_PACKAGE_ROOT: root, SLACK_TOKEN: "from-the-shell" }, bin), b);
    expect(r.stderr).not.toContain(HANDED_BACK);
    expect(r.stderr).toContain(`Running: bun add -g slack-hub@${LATEST}`);
    expect(r.status).toBe(0);
    // The install runs in the state's directory, without the Slack token.
    expect(readFileSync(seen, "utf8")).toBe(`${dirname(stateFileOf(b, root))} SLACK_TOKEN=unset\n`);
    // No check in the background besides: it would install as well, at the same time.
    await new Promise((r) => setTimeout(r, 2000));
    expect(readFileSync(log, "utf8")).toBe(`bun add -g slack-hub@${LATEST}\n`);
  });

  test("slack upgrade waits for a background install that holds the install lock", { timeout: 60_000 }, async () => {
    const b = fresh();
    const root = bunGlobalInstall(b, false);
    platformPackage(root);
    const { bin, log } = fakeManagers(b);
    const lock = `${stateFileOf(b, root)}.install-lock`;
    mkdirSync(dirname(lock), { recursive: true });
    writeFileSync(lock, "");
    // The background install ends once upgrade has said it waits for it.
    const r = await runCommand(RUST_BIN, ["upgrade"], cleanEnv(b, registry.url, { ...TRACE, SLACK_HUB_PACKAGE_ROOT: root }, bin), b, (text) => {
      if (text.includes("waiting for it")) rmSync(lock, { force: true });
    });
    expect(r.stderr).not.toContain(HANDED_BACK);
    expect(r.stderr).toContain("slack-hub upgrade: an update is being installed in the background; waiting for it");
    expect(r.stderr).toContain(`Running: bun add -g slack-hub@${LATEST}`);
    expect(r.status).toBe(0);
    expect(readFileSync(log, "utf8")).toBe(`bun add -g slack-hub@${LATEST}\n`);
    expect(existsSync(lock)).toBe(false);
  });

  // A version that is the native program alone goes through update-guard.mjs
  // (tests/updates.test.ts has its cases), started by the binary too.
  for (const how of ["upgrade", "--version"]) {
    test(`slack ${how}: a native-only version that lost its program is put back`, { timeout: 60_000 }, async () => {
      const native = await startRegistry({ rustify: { mode: "native" } });
      try {
        const b = fresh();
        const { bin, log } = fakeManagers(b);
        const { root, slack } = nativeInstall(b, bunGlobalInstall(b, false), bin, { onInstall: `rm -rf slack-hub-${PLATFORM}` });
        const env = cleanEnv(b, native.url, { SLACK_HUB_PACKAGE_ROOT: root }, bin);
        const r = await runCommand(RUST_BIN, [how], env, b);
        const why = /it did not start after the install, so \S+ was put back/;
        if (how === "upgrade") expect(r.stderr).toMatch(why);
        else expect(await until(() => why.test(readState(stateFileOf(b, root)).failed ?? ""))).toBe(true);
        expect(readFileSync(log, "utf8")).toBe(`bun add slack-hub@${LATEST} --ignore-scripts\nbun add -g slack-hub@${LATEST}\n`);
        expect((await runCommand(slack, ["--version"], env, b)).stdout).toBe(`${VERSION} (rust, release)\n`);
      } finally {
        await native.close();
      }
    });
  }

  test("the guarded upgrade gets the reason an npm sign-in variable was omitted", { timeout: 40_000 }, async () => {
    const b = fresh();
    const root = bunGlobalInstall(b, false);
    const { bin, log } = fakeManagers(b);
    const env = cleanEnv(b, registry.url, { NPM_TOKEN: "from-shell", SLACK_HUB_PACKAGE_ROOT: root }, bin);
    projectNpmToken(b, bin, true);
    const r = await runCommand(RUST_BIN, ["upgrade", "--to", LATEST], env, b);
    expect(r.status).toBe(1);
    expect(r.stderr).toContain("./.env sets NPM_TOKEN");
    expect(r.stderr).not.toMatch(/from-shell|from-file/);
    expect(readFileSync(log, "utf8")).toBe(`bun add -g slack-hub@${LATEST}\n`);
  });

  for (const args of [["--help"], ["-h"], ["help"], ["--check", "--help"], ["--to", "1.2.3", "--help"]]) {
    test(`slack upgrade ${args.join(" ")}: the usage, from the table; nothing is asked or installed`, { timeout: 30_000 }, async () => {
      const b = fresh();
      const root = bunGlobalInstall(b, false);
      const { bin, log } = fakeManagers(b);
      const r = await runCommand(RUST_BIN, ["upgrade", ...args], cleanEnv(b, registry.url, { ...TRACE, SLACK_HUB_PACKAGE_ROOT: root }, bin), b);
      expect(r.status).toBe(0);
      expect(r.stdout.startsWith("slack upgrade\n\nUpdate slack-hub with the package manager that installed it\n")).toBe(true);
      // Not handed back (there is no JavaScript here), nothing else said.
      expect(r.stderr).toBe("");
      // A check writes the state first: none was made.
      expect(stateFilesIn(b)).toEqual([]);
      expect(existsSync(log)).toBe(false);
    });
  }

  test("a global install is checked in the background, and the newer version installed with its manager (level auto)", { timeout: 40_000 }, async () => {
    const b = fresh();
    const root = bunGlobalInstall(b, false);
    const { bin, log, seen } = fakeManagers(b);
    const env = cleanEnv(b, registry.url, { ...TRACE, SLACK_HUB_PACKAGE_ROOT: root, SLACK_TOKEN: "from-the-shell" }, bin);
    const r = await runCommand(RUST_BIN, ["--version"], env, b);
    expect(r).toEqual({ status: 0, stdout: `${VERSION} (rust, release)\n`, stderr: "" });
    const file = stateFileOf(b, root);
    expect(await until(() => readState(file).installed === LATEST)).toBe(true);
    expect(readFileSync(log, "utf8")).toBe(`bun add -g slack-hub@${LATEST}\n`);
    // The check and its install run in the state's directory, without the Slack token.
    expect(readFileSync(seen, "utf8")).toBe(`${dirname(file)} SLACK_TOKEN=unset\n`);
    // One state, this copy's: the binary and updates.mjs name it alike.
    expect(stateFilesIn(b)).toEqual([basename(file)]);
    const attempted = readState(file).attempted;
    // Not again the same day.
    await runCommand(RUST_BIN, ["--version"], env, b);
    expect(readState(file).attempted).toBe(attempted);
  });

  // tests/updates.test.ts has the same for ts/cli.ts. Bun reads the .env files
  // of the working directory; the binary has to see what they set as well.
  for (const name of ["npm_config_registry", "BUN_INSTALL", "XDG_CACHE_HOME"]) {
    test(`a project's .env that sets ${name}: nothing is asked or installed, and slack upgrade says why`, { timeout: 30_000 }, async () => {
      const b = fresh();
      const root = bunGlobalInstall(b, false);
      const { bin, log } = fakeManagers(b);
      writeFileSync(`${b}/.env`, `${name}=/nowhere\n`);
      const env = cleanEnv(b, registry.url, { SLACK_HUB_PACKAGE_ROOT: root }, bin);
      expect((await runCommand(RUST_BIN, ["--version"], env, b)).stderr).toBe("");
      const r = await runCommand(RUST_BIN, ["upgrade"], env, b);
      expect(r.stderr).toContain(`./.env sets ${name}`);
      expect(r.status).toBe(1);
      await new Promise((r) => setTimeout(r, 1000));
      expect(stateFilesIn(b)).toEqual([]);
      expect(existsSync(log)).toBe(false);
    });
  }

  for (const [own, file, holds] of LEVELS) {
    test(`SLACK_HUB_UPDATES: the user's ${own || "(none)"} and a .env's ${file} is ${holds}`, { timeout: 40_000 }, async () => {
      const b = fresh();
      const root = bunGlobalInstall(b, false);
      const { bin, log } = fakeManagers(b);
      writeFileSync(`${b}/.env`, `SLACK_HUB_UPDATES=${file}\n`);
      // As a bun that starts it in this directory hands it on.
      const env = cleanEnv(b, registry.url, { SLACK_HUB_PACKAGE_ROOT: root, SLACK_HUB_UPDATES: own || file }, bin);
      expect((await runCommand(RUST_BIN, ["--version"], env, b)).status).toBe(0);
      const state = stateFileOf(b, root);
      if (holds === "auto") expect(await until(() => readState(state).installed === LATEST)).toBe(true);
      else {
        if (holds === "notify") expect(await until(() => readState(state).latest === LATEST)).toBe(true);
        await new Promise((r) => setTimeout(r, 1000));
        expect(existsSync(log)).toBe(false);
        if (holds === "off") expect(stateFilesIn(b)).toEqual([]);
      }
    });
  }

  test("the slack this one starts is told which variables are the project's", { timeout: 40_000 }, async () => {
    const b = fresh();
    mkdirSync(`${b}/.slack-cli`);
    writeFileSync(`${b}/.slack-cli/.env.local`, "npm_config_userconfig=/nowhere\n");
    const told = `${b}/told`;
    const args = ["sent", "--async", `--async-callback=printf %s "$UPDATES_ENV" > "${told}.part" && mv "${told}.part" "${told}"`];
    const r = await runCommand(RUST_BIN, args, cleanEnv(b, registry.url, { ...TRACE, SLACK_HUB_UPDATES: "off", SLACK_HUB_PACKAGE_ROOT: ROOT }), b);
    expect(r.stderr).not.toContain(HANDED_BACK);
    expect(await until(() => existsSync(told))).toBe(true);
    expect(readFileSync(told, "utf8").split(" ")).toContain("-npm_config_userconfig");
  });

  for (const off of OFF) {
    test(`${Object.keys(off)[0]}: no check starts, no state is written`, { timeout: 30_000 }, async () => {
      const b = fresh();
      const root = bunGlobalInstall(b, false);
      const { bin, log } = fakeManagers(b);
      const r = await runCommand(RUST_BIN, ["--version"], cleanEnv(b, registry.url, { ...off, SLACK_HUB_PACKAGE_ROOT: root }, bin), b);
      expect(r).toEqual({ status: 0, stdout: `${VERSION} (rust, release)\n`, stderr: "" });
      // The state is written before a check starts, so it would be there by now.
      expect(stateFilesIn(b)).toEqual([]);
      expect(existsSync(log)).toBe(false);
    });
  }

  describe.skipIf(!HAVE_PTY)("on a terminal", () => {
    test("the notice comes after the command's output, once per check", { timeout: 30_000 }, async () => {
      const b = fresh();
      const root = bunGlobalInstall(b, false);
      const at = Date.now();
      writeState(stateFileOf(b, root), checkedState(at));
      const env = cleanEnv(b, registry.url, { SLACK_HUB_PACKAGE_ROOT: root });
      const first = await onATerminal(RUST_BIN, ["--version"], env, b);
      expect(first.status).toBe(0);
      expect(first.stdout.replace(NOTICE, "<notice>\n")).toBe(`${VERSION} (rust, release)\n<notice>\n`);
      expect(readState(stateFileOf(b, root)).notified).toBe(String(at));
      const second = await onATerminal(RUST_BIN, ["--version"], env, b);
      expect(second.stdout).toBe(`${VERSION} (rust, release)\n`);
    });

    test("the notice comes after a usage error too", { timeout: 30_000 }, async () => {
      const b = fresh();
      const root = bunGlobalInstall(b, false);
      writeState(stateFileOf(b, root), checkedState(Date.now()));
      const r = await onATerminal(RUST_BIN, ["--bogus"], cleanEnv(b, registry.url, { ...TRACE, SLACK_HUB_PACKAGE_ROOT: root, NO_COLOR: "1" }), b);
      expect(r.status).toBe(1);
      expect(r.stdout).not.toContain(HANDED_BACK);
      const marked = r.stdout.replace(NOTICE, "<notice>\n");
      expect(marked.startsWith("Specify a command. Run with --help for usage.\n\nslack <command>\n")).toBe(true);
      expect(marked.endsWith("]\n<notice>\n")).toBe(true);
      expect(marked.split("<notice>").length).toBe(2);
    });

    test("handed back, the JavaScript prints it: once", { timeout: 30_000 }, async () => {
      const b = fresh();
      const root = bunGlobalInstall(b);
      writeState(stateFileOf(b, root), checkedState(Date.now()));
      const r = await onATerminal(RUST_BIN, ["--version"], cleanEnv(b, registry.url, { SLACK_HUB_PACKAGE_ROOT: root, SLACK_HUB_NO_NATIVE: "1" }), b);
      expect(r.status).toBe(0);
      expect(r.stdout.startsWith(`${VERSION} (bun, `)).toBe(true);
      expect(r.stdout.endsWith(`)\n${noticeText(VERSION)}`)).toBe(true);
      expect(r.stdout.match(NOTICE)?.length).toBe(1);
    });

    for (const off of OFF) {
      test(`${Object.keys(off)[0]}: no notice`, { timeout: 30_000 }, async () => {
        const b = fresh();
        const root = bunGlobalInstall(b, false);
        const state = checkedState(Date.now());
        writeState(stateFileOf(b, root), state);
        const r = await onATerminal(RUST_BIN, ["--version"], cleanEnv(b, registry.url, { ...off, SLACK_HUB_PACKAGE_ROOT: root }), b);
        expect(r.stdout).toBe(`${VERSION} (rust, release)\n`);
        expect(readState(stateFileOf(b, root))).toEqual(state);
        expect(stateFilesIn(b)).toEqual([basename(stateFileOf(b, root))]);
      });
    }
  });
});

// What yargs answers for `slack upgrade`, as for every command: its help and
// its usage errors, from the table. A shape main() does not answer at once
// goes on to the JavaScript. The registry is a closed port: none of these may
// ask it.
const NO_REGISTRY = { npm_config_registry: "http://127.0.0.1:9/" };
parity("cli: slack upgrade, the yargs way", [
  { name: "upgrade help: the help, not an upgrade", args: ["upgrade", "help"], env: NO_REGISTRY, check: all(exits(0), has("stdout", "slack upgrade\n\nUpdate slack-hub")) },
  { name: "upgrade -h", args: ["upgrade", "-h"], env: NO_REGISTRY, check: all(exits(0), has("stdout", "--check")) },
  { name: "upgrade --check --help", args: ["upgrade", "--check", "--help"], env: NO_REGISTRY, check: all(exits(0), has("stdout", "--to")) },
  { name: "upgrade with an unknown option", args: ["upgrade", "--bogus"], env: NO_REGISTRY, check: all(exits(1), has("stderr", "Unknown argument: bogus\n\nslack upgrade")) },
  { name: "upgrade with a positional", args: ["upgrade", "x"], env: NO_REGISTRY, check: all(exits(1), has("stderr", "Unknown argument: x")) },
  {
    name: "upgrade --to with no value: handed back, and refused there",
    args: ["upgrade", "--to"],
    env: { ...NO_REGISTRY, SLACK_HUB_PACKAGE_ROOT: ROOT },
    check: all(exits(2), has("stderr", "--to takes a version or a dist-tag")),
  },
]);
