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
  BUN, HAVE_PTY, LATEST, LEVELS, PLATFORM, ROOT, VERSION, bunGlobalInstall, checkedState, cleanEnv, fakeManagers, nativeInstall, noticeText, observeUpgradeAuth, onATerminal,
  platformPackage, projectNpmToken, runCommand, startRegistry, stateFileOf, stateFilesIn, tempBase, until, type Registry,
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
    expect(r.stderr).toContain(`Running: bun add -g slack-hub@${LATEST}`);
    expect(r.status).toBe(0);
    expect(readState(stateFileOf(b, root)).installed).toBe(LATEST);
    // The install runs in the state's directory, without the Slack token.
    expect(readFileSync(seen, "utf8")).toBe(`${dirname(stateFileOf(b, root))} SLACK_TOKEN=unset\n`);
    // A background check would install as well, at the same time.
    await new Promise((r) => setTimeout(r, 2000));
    expect(readFileSync(log, "utf8")).toBe(`bun add -g slack-hub@${LATEST}\n`);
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
    expect(r.stderr).toContain(`Running: bun add -g slack-hub@${LATEST}`);
    expect(r.status).toBe(0);
    expect(readFileSync(log, "utf8")).toBe(`bun add -g slack-hub@${LATEST}\n`);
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

// The directory a command runs in may be anybody's.
describe.skipIf(!UNIX)("a project's .env and the user's own settings (ts/cli.ts)", () => {
  const installed = (file: string, extra: Record<string, string> = {}) => {
    const b = fresh();
    const root = bunGlobalInstall(b);
    const { bin, log } = fakeManagers(b);
    writeFileSync(join(b, ".env"), file);
    const env = cleanEnv(b, registry.url, extra, bin);
    return { base: b, log, file: stateFileOf(b, root), run: (...args: string[]) => runCommand(BUN, [join(root, "ts", "cli.ts"), ...args], env, b) };
  };

  for (const name of ["npm_config_registry", "BUN_INSTALL", "XDG_CACHE_HOME"]) {
    test(`a .env that sets ${name}: nothing is asked or installed, and slack upgrade says why`, { timeout: 40_000 }, async () => {
      const other = await startRegistry();
      try {
        const it = installed(`${name}=${name === "npm_config_registry" ? other.url : "/nowhere"}\n`);
        expect((await it.run("--version")).stderr).toBe("");
        const r = await it.run("upgrade");
        expect(r.stderr).toContain(`./.env sets ${name}`);
        expect(r.status).toBe(1);
        await new Promise((r) => setTimeout(r, 1000));
        expect(stateFilesIn(it.base)).toEqual([]);
        expect(existsSync(it.log)).toBe(false);
        expect(other.seen).toEqual([]);
      } finally {
        await other.close();
      }
    });
  }

  for (const [own, file, holds] of LEVELS) {
    test(`SLACK_HUB_UPDATES: the user's ${own || "(none)"} and a .env's ${file} is ${holds}`, { timeout: 40_000 }, async () => {
      const it = installed(`SLACK_HUB_UPDATES=${file}\n`, own ? { SLACK_HUB_UPDATES: own } : {});
      expect((await it.run("--version")).status).toBe(0);
      if (holds === "auto") expect(await until(() => readState(it.file).installed === LATEST)).toBe(true);
      else {
        if (holds === "notify") expect(await until(() => readState(it.file).latest === LATEST)).toBe(true);
        await new Promise((r) => setTimeout(r, 1000));
        expect(existsSync(it.log)).toBe(false);
        if (holds === "off") expect(stateFilesIn(it.base)).toEqual([]);
      }
    });
  }

  test("the slack this one starts is told which variables are the project's", { timeout: 40_000 }, async () => {
    const it = installed("", { SLACK_HUB_UPDATES: "off" });
    mkdirSync(join(it.base, ".slack-cli"));
    writeFileSync(join(it.base, ".slack-cli", ".env.local"), "npm_config_userconfig=/nowhere\n");
    const told = join(it.base, "told");
    await it.run("sent", "--async", `--async-callback=printf %s "$UPDATES_ENV" > "${told}.part" && mv "${told}.part" "${told}"`);
    expect(await until(() => existsSync(told))).toBe(true);
    expect(readFileSync(told, "utf8").split(" ")).toContain("-npm_config_userconfig");
  });
});

// What follows 2.6.x has no JavaScript commands (its manifest says rustify.mode
// "native"): where the native program is missing, slack would stop working.
describe.skipIf(!UNIX)("a version that runs as the native program alone (update-guard.mjs)", () => {
  let native: Registry;
  let silent: Registry;
  beforeAll(async () => {
    native = await startRegistry({ rustify: { mode: "native" }, optionalDependencies: { [`slack-hub-${PLATFORM}`]: "x" } });
    silent = await startRegistry({ version: undefined });
  });
  afterAll(async () => {
    await native.close();
    await silent.close();
  });
  const HOW = `To get it, turn optional dependencies on and run: bun add -g slack-hub@${VERSION}`;
  /** A bun global install, its package managers, and a run of its ts/cli.ts. */
  const installed = (from: Registry, extra: Record<string, string> = {}) => {
    const b = fresh();
    const root = bunGlobalInstall(b);
    const { bin, log } = fakeManagers(b);
    const env = cleanEnv(b, from.url, extra, bin);
    return {
      base: b, env, root, bin, file: stateFileOf(b, root),
      run: (...args: string[]) => runCommand(BUN, [join(root, "ts", "cli.ts"), ...args], env, b),
      onTty: (...args: string[]) => onATerminal(BUN, [join(root, "ts", "cli.ts"), ...args], env, b),
      installs: () => (existsSync(log) ? readFileSync(log, "utf8") : ""),
    };
  };

  test("the check-only helper runs without npm sign-in settings", { timeout: 30_000 }, async () => {
    const it = installed(registry, { NPM_TOKEN: "from-shell" });
    const auth = observeUpgradeAuth(it.base, it.root);
    expect((await it.run("upgrade", "--check")).status).toBe(0);
    expect(auth()).toBe("absent");
    expect(it.installs()).toBe("");
    expect((await it.run("upgrade")).status).toBe(0);
    expect(auth()).toBe("present");
  });

  for (const updates of ["auto", "notify"]) {
    test(`the background check leaves it out where there is no native program (${updates}), and says so once`, { timeout: 60_000 }, async () => {
      const it = installed(native, { SLACK_HUB_UPDATES: updates });
      const checkedAgain = async (): Promise<void> => {
        const before = readState(it.file);
        writeState(it.file, { ...before, attempted: "1" });
        await it.run("--version");
        expect(await until(() => { const s = readState(it.file); return s.checked !== before.checked && s.command !== "bun add -g slack-hub@latest"; })).toBe(true);
      };
      await checkedAgain();
      const state = readState(it.file);
      expect(state.latest).toBe(LATEST);
      expect(state.command).toBe(`it needs the native program, which is missing here. ${HOW}`);
      if (HAVE_PTY) {
        expect((await it.onTty("--version")).stdout).toContain(`slack-hub ${LATEST} is available (this is ${VERSION}). Update: ${state.command}\n`);
        // The next day's check finds the same version: nothing more is said.
        await checkedAgain();
        expect((await it.onTty("--version")).stdout).not.toContain("is available");
      }
      expect(it.installs()).toBe("");
    });
  }

  test("the daily check becoming due during startup cannot start a second, unguarded check", { timeout: 40_000 }, async () => {
    const it = installed(native);
    // The last attempt was a day ago less one millisecond on the first
    // clock read. A second scheduler would find the check due.
    writeState(it.file, { attempted: "1" });
    const script = join(it.root, "start.mjs");
    writeFileSync(script, `
      import { guardedOnStart } from "./update-guard.mjs";
      import { DAY } from "./updates.mjs";
      let now = DAY;
      Date.now = () => now++;
      guardedOnStart({ pkg: "slack-hub", tool: "slack-hub", from: import.meta.url, level: "auto" });
    `);
    const r = await runCommand(BUN, [script], it.env, it.base);
    expect(r.status).toBe(0);
    expect(readState(it.file).attempted).toBe("1");
    // The next invocation is due. It has to check through the guard.
    await it.run("--version");
    expect(await until(() => readState(it.file).command?.includes("needs the native program") === true)).toBe(true);
    expect(it.installs()).toBe("");
  });

  test("a program that does not start is as good as none", { timeout: 40_000 }, async () => {
    const it = installed(native);
    platformPackage(it.root, 1);
    expect((await it.run("upgrade")).status).toBe(1);
    expect(it.installs()).toBe("");
  });

  // With the native program: tried in a directory of its own, installed, and
  // looked at once more.
  const TRIAL = `bun add slack-hub@${LATEST} --ignore-scripts\n`;
  const INSTALL = `bun add -g slack-hub@${LATEST}\n`;
  const TRYING = `slack-hub upgrade: trying slack-hub@${LATEST} in the cache directory first; this may take a few minutes…\n`;
  const LOSE = `rm -rf slack-hub-${PLATFORM}`;
  const PUT_BACK = `it did not start after the install, so ${VERSION} was put back`;
  const NOT_FETCHED = `its native program for ${PLATFORM} could not be fetched and started, so nothing was installed`;
  const withNative = (options: Parameters<typeof nativeInstall>[3] = {}, from = native, extra: Record<string, string> = {}) => {
    const it = installed(from, extra);
    const { root, slack } = nativeInstall(it.base, it.root, it.bin, options);
    return {
      ...it, slack, file: stateFileOf(it.base, root), program: join(options.npm ? join(root, "node_modules") : dirname(root), `slack-hub-${PLATFORM}`),
      run: (...args: string[]) => runCommand(BUN, [join(root, "ts", "cli.ts"), ...args], it.env, it.base),
      says: async () => (await runCommand(slack, ["--version"], it.env, it.base)).stdout,
      version: () => JSON.parse(readFileSync(join(root, "package.json"), "utf8")).version as string,
    };
  };
  const OLD = `${VERSION} (rust, release)\n`;
  const NEW = `${LATEST} (rust, release)\n`;

  for (const args of [["upgrade"], ["upgrade", "--to", "latest"], ["upgrade", "--to", "next"], ["--version"]]) {
    test(`with a working native program, ${args.join(" ")} pins the inspected hybrid version`, { timeout: 40_000 }, async () => {
      // Initially the requested tag is hybrid. Looking it up again would get a native-only version.
      let moved = false;
      const changing = await startRegistry((version) => {
        if (version === LATEST && !moved) {
          moved = true;
          return { version: "9.8.0", rustify: { mode: "hybrid" } };
        }
        return { rustify: { mode: "native" } };
      });
      try {
        const it = installed(changing);
        platformPackage(it.root);
        const r = await it.run(...args);
        expect(r.status).toBe(0);
        if (args[0] === "--version") expect(await until(() => readState(it.file).installed !== undefined)).toBe(true);
        else expect(r.stderr).toBe("Running: bun add -g slack-hub@9.8.0\n");
        expect(it.installs()).toBe("bun add -g slack-hub@9.8.0\n");
        expect(readState(it.file).installed).toBe("9.8.0");
        expect(changing.seen.filter((path) => path === "/slack-hub/latest")).toHaveLength(1);
      } finally {
        await changing.close();
      }
    });
  }

  const hybridTrial = `echo '{"version":"${LATEST}","rustify":{"mode":"hybrid"}}' > slack-hub/package.json`;
  test("a trial that found a hybrid package pins that version for the real install", { timeout: 40_000 }, async () => {
    const it = withNative({ onTrial: hybridTrial }, silent);
    const r = await it.run("upgrade");
    expect(r.status).toBe(0);
    expect(it.installs()).toBe(TRIAL.replace(LATEST, "latest") + INSTALL);
    expect(readState(it.file).installed).toBe(LATEST);
  });

  test("a background native trial that got a hybrid package does not record a successful install", { timeout: 40_000 }, async () => {
    const it = withNative({ onTrial: hybridTrial });
    await it.run("--version");
    expect(await until(() => readState(it.file).checked !== undefined)).toBe(true);
    expect(it.installs()).toBe(TRIAL);
    expect(readState(it.file).installed).toBeUndefined();
    expect(readState(it.file).failed).toContain("nothing was installed");
    expect(await it.says()).toBe(OLD);
  });

  test("a partial version in the trial manifest cannot become a moving install target", { timeout: 40_000 }, async () => {
    const it = withNative({ onTrial: hybridTrial.replace(LATEST, "9.9") }, silent);
    expect((await it.run("upgrade")).status).toBe(1);
    expect(it.installs()).toBe(TRIAL.replace(LATEST, "latest"));
    expect(await it.says()).toBe(OLD);
  });

  test("a current hybrid latest is a no-op unless that version was requested explicitly", { timeout: 40_000 }, async () => {
    const same = await startRegistry({ version: VERSION, rustify: { mode: "hybrid" } });
    try {
      const it = installed(same);
      platformPackage(it.root);
      expect((await it.run("upgrade")).stdout).toBe(`slack-hub ${VERSION} is the latest version.\n`);
      expect(it.installs()).toBe("");
      expect((await it.run("upgrade", "--to", VERSION)).status).toBe(0);
      expect(it.installs()).toBe(`bun add -g slack-hub@${VERSION}\n`);
    } finally {
      await same.close();
    }
  });

  test("a pinned hybrid latest still checks the version on disk after waiting for the lock", { timeout: 40_000 }, async () => {
    const it = installed(registry);
    platformPackage(it.root);
    const lock = `${it.file}.install-lock`;
    mkdirSync(dirname(lock), { recursive: true });
    writeFileSync(lock, "");
    const r = await runCommand(BUN, [join(it.root, "ts", "cli.ts"), "upgrade"], it.env, it.base, (text) => {
      if (text.includes("waiting for it") && existsSync(lock)) {
        writeFileSync(join(it.root, "package.json"), JSON.stringify({ version: "10.0.0" }));
        rmSync(lock);
      }
    });
    expect(r.status).toBe(0);
    expect(r.stdout).toBe("slack-hub 10.0.0 is installed; it runs from the next start.\n");
    expect(it.installs()).toBe("");
    expect(existsSync(lock)).toBe(false);
  });

  test("with the native program, the background check installs it", { timeout: 40_000 }, async () => {
    const it = withNative();
    await it.run("--version");
    expect(await until(() => readState(it.file).installed === LATEST)).toBe(true);
    expect(it.installs()).toBe(TRIAL + INSTALL);
    expect(await it.says()).toBe(NEW);
    // Nothing is left behind.
    expect(stateFilesIn(it.base)).toEqual([basename(it.file)]);
  });

  test("the trial and the install get the variables updates.mjs allows, a slack started to see whether it starts does not", { timeout: 60_000 }, async () => {
    const it = withNative({ npm: true }, native, { NPM_TOKEN: "the-users", SLACK_TOKEN: "the-users" });
    // The user's own npm configuration names NPM_TOKEN; the project's sets what steers an install.
    writeFileSync(join(it.env.HOME!, ".npmrc"), "//registry.example/:_authToken=${NPM_TOKEN}\n");
    mkdirSync(join(it.base, ".slack-cli"));
    writeFileSync(join(it.base, ".slack-cli", ".env.local"), "npm_config_userconfig=/nowhere\nHTTP_PROXY=http://127.0.0.1:9\n");
    const got = join(it.base, "got.log");
    const line = (who: string) => `echo "${who} $NPM_TOKEN,$SLACK_TOKEN,$npm_config_userconfig,$HTTP_PROXY" >> "${got}"\n`;
    for (const [file, who] of [[join(it.bin, "npm"), "npm"], [join(it.program, "bin", "slack"), "slack"]] as const) {
      const text = readFileSync(file, "utf8");
      rmSync(file);
      writeFileSync(file, text.replace("#!/bin/sh\n", () => `#!/bin/sh\n${line(who)}`), { mode: 0o755 });
    }
    expect((await it.run("upgrade")).status).toBe(0);
    expect(it.installs().split("\n").length).toBe(3);
    expect(readFileSync(got, "utf8")).toBe("slack ,,,\nnpm the-users,,,\nnpm the-users,,,\n");
  });

  test("a public native upgrade continues without an npm sign-in token also set by the project", { timeout: 40_000 }, async () => {
    const it = withNative({}, native, { NPM_TOKEN: "from-shell" });
    projectNpmToken(it.base, it.bin);
    expect((await it.run("upgrade", "--check")).status).toBe(0);
    expect(it.installs()).toBe("");
    expect((await it.run("upgrade")).status).toBe(0);
    expect(it.installs()).toBe(TRIAL + INSTALL);
    expect(await it.says()).toBe(NEW);
  });

  for (const mode of ["native", "hybrid"] as const) {
    test(`project and npm use the same token name: a failed ${mode} install explains what was left out`, { timeout: 40_000 }, async () => {
      const env = { NPM_TOKEN: "from-shell" };
      const it = mode === "native" ? withNative({ onTrial: LOSE }, native, env) : installed(registry, env);
      projectNpmToken(it.base, it.bin, mode === "hybrid");
      const r = await it.run("upgrade", "--to", LATEST);
      expect(r.status).toBe(1);
      expect(r.stderr).toContain("without a variable that your npm configuration names, because ./.env sets NPM_TOKEN");
      expect(r.stderr).not.toMatch(/from-shell|from-file/);
      expect(it.installs()).toBe(mode === "native" ? TRIAL : INSTALL);
      writeState(it.file, { attempted: "1" });
      await it.run("--version");
      expect(await until(() => readState(it.file).failed !== undefined)).toBe(true);
      const state = readState(it.file);
      expect(state.failed).toContain("./.env sets NPM_TOKEN");
      expect(state.failed).not.toMatch(/from-shell|from-file/);
      if (mode === "native") expect(state.command).toContain("./.env sets NPM_TOKEN");
      expect(it.installs()).toBe((mode === "native" ? TRIAL : INSTALL).repeat(2));
    });
  }

  for (const from of ["native", "silent"] as const) {
    test(`with the native program, slack upgrade installs it (registry: ${from})`, { timeout: 40_000 }, async () => {
      // Where the manifest cannot be read, what the package manager got decides.
      const it = withNative({}, from === "native" ? native : silent);
      expect((await it.run("upgrade")).status).toBe(0);
      expect(it.installs()).toBe(from === "native" ? TRIAL + INSTALL : TRIAL.replace(LATEST, "latest") + INSTALL);
      expect(await it.says()).toBe(NEW);
    });
  }

  test("where its platform package cannot be fetched, nothing is installed", { timeout: 60_000 }, async () => {
    const it = withNative({ onTrial: LOSE });
    await it.run("--version");
    expect(await until(() => readState(it.file).failed !== undefined)).toBe(true);
    expect(readState(it.file).command).toBe(`slack upgrade (${NOT_FETCHED})`);
    const r = await it.run("upgrade");
    expect(r.stderr).toBe(`${TRYING}slack-hub upgrade: ${LATEST} is not installed: ${NOT_FETCHED}; this is ${VERSION}.\n`);
    expect(r.status).toBe(1);
    expect(it.installs()).toBe(TRIAL + TRIAL);
    expect(await it.says()).toBe(OLD);
  });

  test("a trial that left a directory without a package.json says the same", { timeout: 40_000 }, async () => {
    const it = withNative({ onTrial: "rm slack-hub/package.json" });
    const r = await it.run("upgrade");
    expect(r.stderr).toBe(`${TRYING}slack-hub upgrade: ${LATEST} is not installed: ${NOT_FETCHED}; this is ${VERSION}.\n`);
    expect(it.installs()).toBe(TRIAL);
  });

  test("while it is being installed, the notice does not name the package manager's command", { timeout: 60_000 }, async () => {
    const it = withNative({ onTrial: `while [ ! -e "$HOME/go-on" ]; do sleep 0.1; done; ${LOSE}` });
    // What an earlier check left: its command would install LATEST unchecked.
    writeState(it.file, { ...checkedState(Date.now()), attempted: "1", latest: "9.0.0" });
    await it.run("--version");
    expect(await until(() => it.installs() === TRIAL)).toBe(true);
    const meanwhile = readState(it.file);
    expect(meanwhile.command).toBe("slack upgrade");
    // Nor is LATEST announced before it is known what became of it.
    expect(meanwhile.latest).toBe("9.0.0");
    if (HAVE_PTY) {
      const { stdout } = await it.onTty("--version");
      expect(stdout).toContain(`slack-hub 9.0.0 is available (this is ${VERSION}). Update: slack upgrade\n`);
      expect(stdout).not.toContain("add -g");
    }
    writeFileSync(join(it.env.HOME!, "go-on"), "");
    expect(await until(() => readState(it.file).failed !== undefined)).toBe(true);
    expect(readState(it.file)).toMatchObject({ latest: LATEST, command: `slack upgrade (${NOT_FETCHED})` });
  });

  test("an install that works is not announced before it is done", { timeout: 60_000 }, async () => {
    const it = withNative({ onInstall: `while [ ! -e "$HOME/go-on" ]; do sleep 0.1; done` });
    await it.run("--version");
    expect(await until(() => it.installs() === TRIAL + INSTALL)).toBe(true);
    const { latest, command } = readState(it.file);
    expect({ latest, command }).toEqual({ latest: undefined, command: "slack upgrade" });
    writeFileSync(join(it.env.HOME!, "go-on"), "");
    expect(await until(() => readState(it.file).installed === LATEST)).toBe(true);
    expect(readState(it.file).latest).toBe(LATEST);
  });

  // The stand-in does what npm does with these settings: every install that
  // does not say otherwise is global.
  test("the trial does not replace this copy where npm is set to install globally", { timeout: 60_000 }, async () => {
    const it = withNative({ npm: true, onTrial: LOSE }, native, { npm_config_global: "true" });
    const npm = join(it.bin, "npm");
    writeFileSync(npm, readFileSync(npm, "utf8").replace('case "$*" in', () =>
      `case "$*" in *" -g "*) ;; *" --no-global --location=project"*) ;; *) [ "$npm_config_global" = true ] && set -- "$@" -g "" ;; esac\ncase "$*" in`));
    await it.run("--version");
    expect(await until(() => readState(it.file).failed !== undefined)).toBe(true);
    expect(it.version()).toBe(VERSION);
    expect(await it.says()).toBe(OLD);
    expect(it.installs()).toBe(`npm add slack-hub@${LATEST} --ignore-scripts --include=optional --no-global --location=project\n`);
  });

  for (const npm of [false, true]) {
    const name = npm ? "npm" : "bun";
    test(`where it is not in place after the install, the version before is put back, once (${name})`, { timeout: 60_000 }, async () => {
      // Without the package manager: this one installs LATEST only.
      const it = withNative({ npm, onInstall: `${npm ? "rm -f ../../bin/slack; " : ""}${LOSE}; exit 0` });
      await it.run("--version");
      expect(await until(() => readState(it.file).failed !== undefined)).toBe(true);
      expect(await it.says()).toBe(OLD);
      expect(it.version()).toBe(VERSION);
      expect(readState(it.file).command).toBe(`slack upgrade (${PUT_BACK})`);
      const calls = it.installs();
      expect(calls.trim().split("\n").length).toBe(2);
      // The next day: checked, not tried again; what was said stays.
      const { checked, ...rest } = readState(it.file);
      writeState(it.file, { ...rest, checked: checked!, attempted: "1" });
      await it.run("--version");
      expect(await until(() => readState(it.file).checked !== checked)).toBe(true);
      await new Promise((r) => setTimeout(r, 1000));
      expect(it.installs()).toBe(calls);
      expect(readState(it.file).command).toBe(`slack upgrade (${PUT_BACK})`);
      expect(stateFilesIn(it.base)).toEqual([basename(it.file)]);
    });
  }

  test("slack upgrade puts it back too, also when it is asked to end meanwhile", { timeout: 40_000 }, async () => {
    const it = withNative({ onInstall: "rm -rf slack-hub; kill -INT $PPID; kill -TERM $PPID; exit 1" });
    const r = await it.run("upgrade");
    expect(r.stderr).toBe(`${TRYING}Running: ${INSTALL}slack-hub upgrade: ${LATEST} is not installed: ${PUT_BACK}; this is ${VERSION}.\n`);
    expect(r.status).toBe(1);
    expect(await it.says()).toBe(OLD);
    // Nor does the background check try it after that.
    await it.run("--version");
    expect(await until(() => readState(it.file).checked !== undefined)).toBe(true);
    await new Promise((r) => setTimeout(r, 1000));
    expect(it.installs()).toBe(TRIAL + INSTALL);
  });

  test("where the state cannot be written, it is not installed in the background", { timeout: 40_000 }, async () => {
    const own = await startRegistry({ rustify: { mode: "native" } });
    try {
      const it = withNative({}, own);
      mkdirSync(it.file, { recursive: true });
      await it.run("--version");
      expect(await until(() => own.seen.includes(`/slack-hub/${VERSION}`))).toBe(true);
      await new Promise((r) => setTimeout(r, 1000));
      expect(it.installs()).toBe("");
    } finally {
      await own.close();
    }
  });

  test("with the native program, --check names slack upgrade, which looks at what it installed", { timeout: 40_000 }, async () => {
    const it = withNative();
    expect((await it.run("upgrade", "--check")).stdout).toBe(`slack-hub ${LATEST} is available (this is ${VERSION}).\nUpdate: slack upgrade\n`);
    expect(readState(it.file).command).toBe("slack upgrade");
  });

  for (const args of [[], ["--to", "latest"], ["--to", "next"]]) {
    test(`${["slack upgrade", ...args].join(" ")} refuses it without the native program`, { timeout: 40_000 }, async () => {
      const it = installed(native);
      const r = await it.run("upgrade", ...args);
      expect(r.stderr).toBe(
        `slack-hub upgrade: ${LATEST} needs the native program, which is missing here, so it was not installed; this stays ${VERSION}.\n` +
        `slack-hub upgrade: ${HOW}\nslack-hub upgrade: To install it all the same: slack upgrade --to ${LATEST}\n`);
      expect(r.status).toBe(1);
      expect(it.installs()).toBe("");
    });
  }

  test("slack upgrade --to that very version installs it, with a warning", { timeout: 40_000 }, async () => {
    const it = installed(native);
    const r = await it.run("upgrade", "--to", LATEST);
    expect(r.stderr).toContain("slack will not start without it");
    expect(r.status).toBe(0);
    expect(it.installs()).toBe(`bun add -g slack-hub@${LATEST}\n`);
  });

  test("slack upgrade --check says what it needs", { timeout: 40_000 }, async () => {
    const it = installed(native);
    const r = await it.run("upgrade", "--check");
    // Nothing else: the command for `latest` would install what does not start.
    expect(r.stdout).toBe(`slack-hub ${LATEST} is available (this is ${VERSION}).\n`);
    expect(r.stderr).toBe(`slack-hub upgrade: ${LATEST} needs the native program, which is missing here. ${HOW}\n`);
    expect(r.status).toBe(0);
    expect(readState(it.file).command).toBe(`it needs the native program, which is missing here. ${HOW}`);
  });

  test.skipIf(!HAVE_PTY)("the notice after slack upgrade --check says it too, and only once", { timeout: 60_000 }, async () => {
    const it = installed(native);
    await it.run("upgrade", "--check");
    const { stdout } = await it.onTty("--version");
    expect(stdout).toContain(`slack-hub ${LATEST} is available (this is ${VERSION}). Update: it needs the native program, which is missing here. ${HOW}\n`);
    expect(stdout).not.toContain("@latest");
    // Asked again, it is the same version: the notice has been shown.
    await it.run("upgrade", "--check");
    expect((await it.onTty("--version")).stdout).not.toContain("is available");
  });

  test("an install of another version that fails leaves no command for it", { timeout: 40_000 }, async () => {
    // `latest` is native only, 9.0.0 still has JavaScript commands.
    const mixed = await startRegistry((version) => ({ rustify: { mode: version === "9.0.0" ? "hybrid" : "native" } }));
    try {
      const it = installed(mixed);
      writeFileSync(join(it.bin, "bun"), "#!/bin/sh\nexit 1\n");
      const r = await it.run("upgrade", "--to", "9.0.0");
      expect(r.stderr).toBe("Running: bun add -g slack-hub@9.0.0\n");
      expect(r.status).toBe(1);
      expect(readState(it.file).command ?? "").not.toContain("@latest");
    } finally {
      await mixed.close();
    }
  });

  test("where the state cannot be written, the check that starts is still the guarded one", { timeout: 40_000 }, async () => {
    const own = await startRegistry({ rustify: { mode: "native" } });
    try {
      const it = installed(own);
      mkdirSync(it.file, { recursive: true });
      expect((await it.run("--version")).status).toBe(0);
      expect(await until(() => own.seen.includes(`/slack-hub/${VERSION}`))).toBe(true);
      // Time for an install, or for a second check, were there one.
      await new Promise((r) => setTimeout(r, 2000));
      expect(own.seen).toEqual(["/slack-hub/latest", `/slack-hub/${VERSION}`]);
      expect(it.installs()).toBe("");
    } finally {
      await own.close();
    }
  });

  test("where there is no build for the system, that is what it says", { timeout: 40_000 }, async () => {
    const bare = await startRegistry({ rustify: { mode: "native" } });
    try {
      expect((await installed(bare).run("upgrade")).stderr).toContain(`There is none for ${PLATFORM}.`);
    } finally {
      await bare.close();
    }
  });

  test("a manifest that cannot be read, or does not say, installs nothing", { timeout: 60_000 }, async () => {
    const it = installed(silent);
    const r = await it.run("upgrade");
    expect(r.stderr).toContain("could not read what the registry says of slack-hub@latest, so nothing was installed");
    expect(r.status).toBe(1);
    const unsaid = await startRegistry({});
    try {
      const other = installed(unsaid);
      await other.run("--version");
      expect(await until(() => readState(other.file).command?.startsWith("it needs") === true)).toBe(true);
      expect((await other.run("upgrade")).status).toBe(1);
      expect(other.installs()).toBe("");
    } finally {
      await unsaid.close();
    }
    expect(it.installs()).toBe("");
  });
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
