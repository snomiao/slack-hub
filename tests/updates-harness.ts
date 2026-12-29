// What the update tests share (tests/updates.test.ts for ts/cli.ts,
// tests/parity/updates.test.ts for the binary): a stand-in npm registry, a
// global install of slack-hub laid out as `bun add -g` lays one out, package
// managers that only write down how they were called, and an environment
// with nothing of this machine's in it. Nothing is installed anywhere.
import { spawn, spawnSync } from "node:child_process";
import { chmodSync, copyFileSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, realpathSync, renameSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import type { AddressInfo } from "node:net";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import pkgJson from "../package.json" with { type: "json" };
import { stateFile } from "../updates.mjs";

export const ROOT = join(dirname(fileURLToPath(import.meta.url)), "..");
/** The bun running the tests: the JavaScript is started with it by path,
 *  since PATH leads to the fake `bun` below. */
export const BUN = process.execPath;
/** The version ts/cli.ts reports: the package.json's. */
export const VERSION: string = pkgJson.version;
/** The registry's `latest` in these tests. */
export const LATEST = "9.9.9";

/** A fresh directory for one test. */
export const tempBase = (): string => realpathSync(mkdtempSync(join(tmpdir(), "slack-updates-")));

export type Registry = { url: string; seen: string[]; close: () => Promise<void> };

/** The platform package's name after `slack-hub-`, on this machine. */
export const PLATFORM = `${process.platform}-${process.arch}`;

/** `/slack-hub/latest` answers LATEST, `/slack-hub/<v>` answers v (not
 *  deprecated), anything else 404. Each is a version with JavaScript
 *  commands, or as `manifest` says (for each version, when a function). */
export async function startRegistry(manifest: object | ((version: string) => object) = { rustify: { mode: "hybrid" } }): Promise<Registry> {
  const seen: string[] = [];
  const server = createServer((req, res) => {
    seen.push(req.url ?? "");
    res.setHeader("content-type", "application/json");
    res.setHeader("connection", "close");
    const m = /^\/slack-hub\/([^/]+)$/.exec(req.url ?? "");
    if (!m) {
      res.statusCode = 404;
      res.end("{}");
      return;
    }
    const v = decodeURIComponent(m[1]!);
    const version = /^\d/.test(v) ? v : LATEST;
    res.end(JSON.stringify({ name: "slack-hub", version, ...(typeof manifest === "function" ? manifest(version) : manifest) }));
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", () => resolve()));
  const url = `http://127.0.0.1:${(server.address() as AddressInfo).port}/`;
  return {
    url,
    seen,
    close: () => new Promise<void>((resolve) => {
      server.closeAllConnections();
      server.close(() => resolve());
    }),
  };
}

/** The environment a command runs in: no CI and no NODE_ENV (`bun test`
 *  sets it to "test"), either of which turns updates off; the cache, HOME
 *  and the package managers' global directories under `base`; the registry
 *  given; PATH with `bin` first when given. */
export function cleanEnv(base: string, registry: string, extra: Record<string, string> = {}, bin?: string): Record<string, string> {
  const home = join(base, "home");
  return {
    PATH: bin ? `${bin}:${process.env.PATH ?? ""}` : (process.env.PATH ?? ""),
    HOME: home,
    USERPROFILE: home,
    XDG_CACHE_HOME: join(base, "cache"),
    LOCALAPPDATA: join(base, "cache"),
    // Were a real package manager ever reached, it would install here, from
    // the stand-in registry.
    BUN_INSTALL: join(home, ".bun"),
    npm_config_prefix: join(base, "npm-prefix"),
    npm_config_registry: registry,
    NPM_CONFIG_REGISTRY: registry,
    BUN_CONFIG_REGISTRY: registry,
    BUN_RUNTIME_TRANSPILER_CACHE_PATH: join(base, "bun-cache"),
    ...extra,
  };
}

/** The update state of the copy at `root`, under cleanEnv's cache: each
 *  copy has its own file (update-check-<copy id>.txt). */
export const stateFileOf = (base: string, root: string): string =>
  stateFile("slack-hub", { XDG_CACHE_HOME: join(base, "cache"), LOCALAPPDATA: join(base, "cache") }, process.platform, root);

/** SLACK_HUB_UPDATES: [the user's own ("" for none), the one a project's .env
 *  sets, which holds]. slack-hub's default is auto. */
export const LEVELS = [
  ["off", "auto", "off"], ["notify", "auto", "notify"], ["auto", "auto", "auto"], ["auto", "notify", "auto"],
  ["", "auto", "auto"], ["", "notify", "notify"], ["", "off", "off"],
] as const;

/** Every update state file under cleanEnv's cache, whichever copy it is for
 *  (and an install lock or a half-written file, which start the same way):
 *  none at all is what "no check started" looks like. */
export function stateFilesIn(base: string): string[] {
  try {
    return readdirSync(join(base, "cache", "slack-hub")).filter((f) => f.startsWith("update-check")).sort();
  } catch {
    return [];
  }
}

/** slack-hub where `bun add -g` puts it, under `base`/home/.bun: its
 *  package.json, updates.mjs and update-guard.mjs, and with `entry`, ts/cli.ts copied so that
 *  its own module URL is the installed package's (the other modules and
 *  node_modules are the checkout's). */
export function bunGlobalInstall(base: string, entry = true): string {
  const root = join(base, "home", ".bun", "install", "global", "node_modules", "slack-hub");
  mkdirSync(root, { recursive: true });
  copyFileSync(join(ROOT, "package.json"), join(root, "package.json"));
  for (const file of ["updates.mjs", "update-guard.mjs"]) copyFileSync(join(ROOT, file), join(root, file));
  if (entry) {
    mkdirSync(join(root, "ts"));
    for (const file of readdirSync(join(ROOT, "ts"))) {
      if (file === "cli.ts") copyFileSync(join(ROOT, "ts", file), join(root, "ts", file));
      else symlinkSync(join(ROOT, "ts", file), join(root, "ts", file));
    }
    symlinkSync(join(ROOT, "node_modules"), join(root, "node_modules"), "dir");
  }
  return root;
}

/** The platform package beside bunGlobalInstall's `root`, with a program that
 *  only ends with `status`: 0 for one that works. */
export function platformPackage(root: string, status = 0): void {
  const dir = join(dirname(root), `slack-hub-${PLATFORM}`);
  mkdirSync(join(dir, "bin"), { recursive: true });
  writeFileSync(join(dir, "package.json"), "{}");
  writeFileSync(join(dir, "bin", "slack"), `#!/bin/sh\nexit ${status}\n`);
  chmodSync(join(dir, "bin", "slack"), 0o755);
}

/** A directory of package managers (bun, npm, pnpm) that only append how
 *  they were called to `log`, and to `seen` the directory they ran in and
 *  whether they got SLACK_TOKEN; and a `node` that is the bun running the
 *  tests (the binary starts updates.mjs with node, else bun, from PATH). */
export function fakeManagers(base: string): { bin: string; log: string; seen: string } {
  const bin = join(base, "fake-bin");
  const log = join(base, "installs.log");
  const seen = join(base, "installs-seen.log");
  mkdirSync(bin, { recursive: true });
  for (const manager of ["bun", "npm", "pnpm"]) {
    writeFileSync(join(bin, manager), `#!/bin/sh\necho "${manager} $*" >> "${log}"\necho "$(pwd) SLACK_TOKEN=\${SLACK_TOKEN-unset}" >> "${seen}"\n`);
    chmodSync(join(bin, manager), 0o755);
  }
  writeFileSync(join(bin, "node"), `#!/bin/sh\nexec "${BUN}" "$@"\n`);
  chmodSync(join(bin, "node"), 0o755);
  return { bin, log, seen };
}

/** The copied guard records only whether it received a synthetic npm variable.
 *  Observe the helper itself, even when it never runs a package manager. */
export function observeUpgradeAuth(base: string, root: string): () => string {
  writeFileSync(join(base, "home", ".npmrc"), "//registry.example/:_authToken=${NPM_TOKEN}\n");
  const script = join(root, "update-guard.mjs");
  const log = join(base, "upgrade-auth");
  const probe = `if (process.argv[1]?.endsWith("update-guard.mjs") && process.argv[2] === "upgrade")
    writeFileSync(${JSON.stringify(log)}, "NPM_TOKEN" in process.env ? "present" : "absent");\n`;
  writeFileSync(script, probe + readFileSync(script, "utf8"));
  return () => readFileSync(log, "utf8");
}

/** The user's npm sign-in variable also occurs in the project. The fake
 *  manager records a call only if it received neither value. */
export function projectNpmToken(base: string, bin: string, failInstall = false): void {
  writeFileSync(join(base, "home", ".npmrc"), "//registry.example/:_authToken=${NPM_TOKEN}\n");
  writeFileSync(join(base, ".env"), "NPM_TOKEN=from-file\n");
  const bun = join(bin, "bun");
  const script = readFileSync(bun, "utf8").replace("#!/bin/sh\n", '#!/bin/sh\n[ -z "${NPM_TOKEN+x}" ] || exit 2\n');
  writeFileSync(bun, script + (failInstall ? "exit 1\n" : ""));
}

/** slack-hub (bunGlobalInstall's `root`) with its native program and the
 *  command `slack`, and a package manager in fakeManagers' `bin` that does
 *  install LATEST, which is the native program alone: into the directory it
 *  runs in, or with -g over `root`. `onTrial` and `onInstall` are shell lines
 *  it ends with, in the node_modules it installed into. With `npm`, `root` is
 *  moved to npm's layout first; returns where it is then, and the command. */
export function nativeInstall(base: string, root: string, bin: string, { onTrial = "", onInstall = "", npm = false } = {}): { root: string; slack: string } {
  const prefix = join(base, "npm-prefix");
  if (npm) {
    mkdirSync(join(prefix, "lib", "node_modules"), { recursive: true });
    renameSync(root, join(prefix, "lib", "node_modules", "slack-hub"));
    root = join(prefix, "lib", "node_modules", "slack-hub");
  }
  const program = (version: string): string => `#!/bin/sh\necho '${version} (rust, release)'\n`;
  platformPackage(root);
  writeFileSync(join(dirname(root), `slack-hub-${PLATFORM}`, "bin", "slack"), program(VERSION));
  // As the packer writes it.
  // Read loosely: the deprecated slack-term mirror deletes `rustify` before it typechecks.
  const { rustify } = pkgJson as { rustify?: { bins?: Record<string, unknown> } };
  const commands = Object.fromEntries(Object.keys(rustify?.bins ?? { slack: 0 }).map((name) => [name, `rustify/${name}`]));
  writeFileSync(join(root, "package.json"), JSON.stringify({ ...pkgJson, bin: commands, optionalDependencies: { [`slack-hub-${PLATFORM}`]: VERSION } }));
  // The command a package manager links: here it starts the program at once.
  mkdirSync(join(root, "rustify"));
  writeFileSync(join(root, "rustify", "slack"), `#!/bin/sh\nexec "${dirname(root)}/slack-hub-${PLATFORM}/bin/slack" "$@"\n`);
  chmodSync(join(root, "rustify", "slack"), 0o755);
  const slack = join(npm ? prefix : join(base, "home", ".bun"), "bin", "slack");
  mkdirSync(dirname(slack), { recursive: true });
  symlinkSync(join(root, "rustify", "slack"), slack);
  // npm keeps the platform package inside the package.
  if (npm) {
    rmSync(join(root, "node_modules"));
    mkdirSync(join(root, "node_modules"));
    symlinkSync(join(ROOT, "node_modules", "yargs"), join(root, "node_modules", "yargs"), "dir");
    renameSync(join(dirname(root), `slack-hub-${PLATFORM}`), join(root, "node_modules", `slack-hub-${PLATFORM}`));
    writeFileSync(join(root, "rustify", "slack"), `#!/bin/sh\nexec "${root}/node_modules/slack-hub-${PLATFORM}/bin/slack" "$@"\n`);
  }
  const manager = join(bin, npm ? "npm" : "bun");
  const manifest = JSON.stringify({ name: "slack-hub", version: LATEST, rustify: { mode: "native", bins: { slack: "slack" } } });
  writeFileSync(manager, readFileSync(manager, "utf8") + `case "$*" in *" -g "*) to="${dirname(root)}" ;; *) to="$PWD/node_modules" ;; esac
rm -rf "$to/slack-hub" "$to/slack-hub-${PLATFORM}"
mkdir -p "$to/slack-hub/rustify" "$to/slack-hub-${PLATFORM}/bin"
cd "$to"
echo '${manifest}' > slack-hub/package.json
echo '{}' > slack-hub-${PLATFORM}/package.json
printf '${program(LATEST).replaceAll("\n", "\\n").replaceAll("'", "'\\''")}' > slack-hub-${PLATFORM}/bin/slack
printf '#!/bin/sh\\nexec "%s/slack-hub-${PLATFORM}/bin/slack" "$@"\\n' "$to" > slack-hub/rustify/slack
chmod +x slack-hub-${PLATFORM}/bin/slack slack-hub/rustify/slack
case "$*" in *" -g "*) :; ${onInstall}
;; *) :; ${onTrial}
;; esac
`);
  return { root, slack };
}

export type Ran = { status: number | null; stdout: string; stderr: string };

/** Runs a command to its end. Asynchronous, so the registry in this process
 *  answers meanwhile. A check it leaves running in the background has no
 *  hold on these pipes. `onStderr` sees its stderr so far, as it comes. */
export function runCommand(cmd: string, args: string[], env: Record<string, string>, cwd: string, onStderr?: (text: string) => void): Promise<Ran> {
  return new Promise((resolve, reject) => {
    const child = spawn(cmd, args, { cwd, env, stdio: ["ignore", "pipe", "pipe"] });
    let stdout = "";
    let stderr = "";
    child.stdout.on("data", (d: Buffer) => (stdout += d.toString("utf8")));
    child.stderr.on("data", (d: Buffer) => {
      stderr += d.toString("utf8");
      onStderr?.(stderr);
    });
    child.on("error", reject);
    child.on("close", (status) => resolve({ status, stdout, stderr }));
  });
}

/** Polls until `ok` holds, for up to `ms`; whether it did. */
export async function until(ok: () => boolean, ms = 20_000): Promise<boolean> {
  const end = Date.now() + ms;
  while (Date.now() < end) {
    if (ok()) return true;
    await new Promise((r) => setTimeout(r, 50));
  }
  return ok();
}

// A terminal for both stdout and stderr (python3's pty module, as the parity
// runner uses): the notice is printed only there. The output comes back on
// stdout, with the terminal's CRLF made LF.
const PTY = [
  "import os, pty, sys",
  "pid, fd = pty.fork()",
  "if pid == 0:",
  "    os.execvp(sys.argv[1], sys.argv[1:])",
  "out = bytearray()",
  "while True:",
  "    try:",
  "        b = os.read(fd, 65536)",
  "    except OSError:",
  "        break",
  "    if not b:",
  "        break",
  "    out += b",
  "_, status = os.waitpid(pid, 0)",
  "sys.stdout.buffer.write(bytes(out))",
  "sys.exit(os.waitstatus_to_exitcode(status) % 256)",
].join("\n");
export const HAVE_PTY = process.platform !== "win32" && spawnSync("python3", ["-I", "-B", "-c", "import pty"]).status === 0;

export async function onATerminal(cmd: string, args: string[], env: Record<string, string>, cwd: string): Promise<Ran> {
  const r = await runCommand("python3", ["-I", "-B", "-c", PTY, cmd, ...args], env, cwd);
  return { ...r, stdout: r.stdout.replace(/\r+\n/g, "\n") };
}

/** The state of a check made `at` that found LATEST, for a bun global
 *  install: not due again for a day, its notice not shown yet. */
export const checkedState = (at: number): Record<string, string> => ({
  attempted: String(at),
  checked: String(at),
  latest: LATEST,
  command: "bun add -g slack-hub@latest",
});

/** The notice for that state, for the version `current`. */
export const noticeText = (current: string): string =>
  `slack-hub ${LATEST} is available (this is ${current}). Update: bun add -g slack-hub@latest\n(SLACK_HUB_UPDATES=off turns these notices off.)\n`;
