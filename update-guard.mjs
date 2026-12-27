// The last 2.6.x: what follows it runs as the native program alone, without
// the JavaScript this version falls back to. So a version whose registry
// manifest says that (rustify.mode "native") is installed by this file, which
// the JavaScript and the native binary (rs/src/update_check.rs) both go
// through. The template's onStart takes a checkScript here. What
// counts as the user's own setting is updates.mjs's to say (`updateEnv`,
// `level`): everything here is read from, and started with, what it leaves.
//
// - Without the native program here, such a version is not installed.
// - With it, it is first installed on trial into a directory of its own, and
//   started there. After the real install slack has to start; where it does
//   not, the copy made before is put back.

import { spawnSync } from "node:child_process";
import {
  closeSync, cpSync, existsSync, lstatSync, mkdirSync, openSync, readFileSync, realpathSync, renameSync, rmSync, statSync, writeFileSync,
} from "node:fs";
import { createRequire } from "node:module";
import path from "node:path";
import { fileURLToPath } from "node:url";
import {
  canUpdate, check, childEnv, compareVersions, findGlobalInstall, installCommand, onStart, parseVersion,
  readState, stateFile, updateEnv, upgrade, versionAt, writeState,
} from "./updates.mjs";

const KEY = `${process.platform === "android" ? "linux" : process.platform}-${process.arch}`;

/** What a slack started only to see whether it starts gets: updates off, so that asking does not start a check of its own. */
const quiet = (env) => ({ ...childEnv(env, { install: false }), SLACK_HUB_UPDATES: "off" });

/** Whether the native program this copy was installed with is there and starts. */
function hasNative(root, env) {
  try {
    const own = realpathSync(root);
    const { name, rustify } = JSON.parse(readFileSync(path.join(own, "package.json"), "utf8"));
    const dir = path.dirname(createRequire(path.join(own, "package.json")).resolve(`${name}-${KEY}/package.json`));
    const file = path.join(dir, "bin", rustify.bins.slack + (process.platform === "win32" ? ".exe" : ""));
    return spawnSync(file, ["--version"], { stdio: "ignore", timeout: 10_000, windowsHide: true, cwd: own, env: quiet(env) }).status === 0;
  } catch {
    return false;
  }
}

// A partial version such as "2.6" would let the package manager resolve a range.
const exactVersion = (version) => typeof version === "string" && version === version.trim() && parseVersion(version)?.core.length === 3;

/** What the registry (the one updates.mjs asks) says of `pkg`@`to`; null when that cannot be read. */
async function manifestOf(pkg, to, env) {
  try {
    const registry = env.npm_config_registry || env.NPM_CONFIG_REGISTRY || "https://registry.npmjs.org/";
    const res = await fetch(`${registry.replace(/\/?$/, "/")}${pkg}/${encodeURIComponent(to)}`, {
      signal: AbortSignal.timeout(15_000),
      headers: { accept: "application/json" },
    });
    const manifest = res.ok ? await res.json() : null;
    return exactVersion(manifest?.version) ? manifest : null;
  } catch {
    return null;
  }
}

/** updates.mjs's fetch, with `manifest` as the answer for `latest`: what is installed is what was looked at. */
const answering = (manifest) => (url, init) =>
  String(url).endsWith("/latest") ? Promise.resolve({ ok: manifest !== null, json: async () => manifest }) : fetch(url, init);

const nativeOnly = (manifest) => manifest?.rustify?.mode === "native";
const hasJavaScript = (manifest) => manifest.rustify?.mode === "hybrid";

/** How this copy gets the native program: the version it is, installed again with its optional dependencies. */
function howToGetIt(install, pkg, current, manifest) {
  if (!manifest.optionalDependencies?.[`${pkg}-${KEY}`]) return `There is none for ${KEY}.`;
  const command = installCommand(install.manager, `${pkg}@${current}`);
  return `To get it, turn optional dependencies on and run: ${install.manager === "npm" ? `${command} --include=optional` : command}`;
}

/** Whether `manifest` is of a version newer than `current` that this copy could not run. */
const outOfReach = (manifest, current) => manifest !== null && !hasJavaScript(manifest) && compareVersions(manifest.version, current) > 0;

const missing = (how) => `it needs the native program, which is missing here. ${how}`;

/**
 * Puts `text` where updates.mjs's `check` has just recorded the install
 * command: the notice ends with it. Said once for each version, not once a
 * day; `before` is the state before that check.
 */
function recordHow(file, before, state, text) {
  state.command = text;
  if (before.latest === state.latest && before.command === state.command && before.notified === before.checked) state.notified = state.checked;
  writeState(file, state);
}

// ─── installing a native-only version where the native program is there ────

const WINDOWS = process.platform === "win32";
const LOCK_STALE = 10 * 60 * 1000;
const UPGRADE = "slack upgrade";

// Like updates.mjs, explain a failed install when an npm sign-in variable
// had to be omitted. The reason names the variable and never its value.
const failure = (why, leftOut) => why && leftOut ? `${why}. The install ran without a variable that your npm configuration names, because ${leftOut}` : why;

// The trial stays in its own directory, also where the user's settings make
// every install global (npm's `global` and `location`, pnpm's `global`): it
// would replace the slack that works, before a copy of it is kept.
const TRIAL_FLAGS = { npm: " --include=optional --no-global --location=project", pnpm: " --no-global", bun: "" };

/** updates.mjs's install lock, which it does not export: whether this process has it now. */
function takeLock(file) {
  const lock = `${file}.install-lock`;
  try {
    if (Date.now() - statSync(lock).mtimeMs < LOCK_STALE) return false;
    rmSync(lock);
  } catch {}
  try {
    closeSync(openSync(lock, "wx"));
    return true;
  } catch {
    return false;
  }
}

/** Runs a package manager's command line as updates.mjs does, for `minutes` at most: its exit code or signal. */
function run(line, cwd, env, stdio, minutes) {
  const [cmd, ...args] = line.split(" ");
  const r = spawnSync(cmd, args, { stdio, shell: WINDOWS, timeout: minutes * 60_000, windowsHide: true, cwd, env: childEnv(env) });
  return r.status ?? r.signal ?? r.error?.message;
}

/** The file `slack` starts; undefined where it is not in the usual place (bun's may be anywhere: bunfig.toml). */
function commandOf({ manager, root }, env) {
  const up = (n) => path.join(root, ...Array(n).fill(".."));
  const dirs = {
    npm: [WINDOWS ? up(2) : path.join(up(3), "bin")],
    bun: [env.BUN_INSTALL_BIN, path.join(up(4), "bin")],
    pnpm: [env.PNPM_HOME && path.join(env.PNPM_HOME, "bin"), env.PNPM_HOME],
  }[manager].filter(Boolean);
  return dirs.map((dir) => path.join(dir, WINDOWS ? (manager === "bun" ? "slack.exe" : "slack.cmd") : "slack")).find((f) => existsSync(f));
}

/** What `slack --version` says, started in `cwd` as the user starts it; null when it does not start. */
function slackSays(command, root, cwd, env) {
  if (!command) return hasNative(root, env) ? (versionAt(root) ?? "") : null;
  const r = spawnSync(WINDOWS ? `"${command}"` : command, ["--version"], {
    encoding: "utf8", stdio: ["ignore", "pipe", "ignore"], timeout: 30_000, windowsHide: true, shell: WINDOWS, cwd, env: quiet(env),
  });
  return r.status === 0 ? r.stdout : null;
}

/** Every file and directory of this copy that npm or bun may change: the package, what it needs, and the manager's own records. */
function partsOf({ manager, root }, command) {
  const parts = new Set();
  const add = (dir) => {
    if (parts.has(dir)) return;
    parts.add(dir);
    const { dependencies, optionalDependencies } = JSON.parse(readFileSync(path.join(dir, "package.json"), "utf8"));
    for (const name of Object.keys({ ...dependencies, ...optionalDependencies })) {
      // One inside `root` is copied with it.
      const beside = path.join(root, "..", name);
      if (existsSync(path.join(beside, "package.json"))) add(beside);
    }
  };
  if (manager === "npm") parts.add(root);
  else {
    add(root);
    for (const name of ["package.json", "bun.lock", "bun.lockb"]) parts.add(path.join(root, "..", "..", name));
  }
  if (command) for (const name of ["slack", "slack-hub"]) for (const ext of ["", ".cmd", ".ps1", ".exe", ".bunx"]) parts.add(path.join(command, "..", name + ext));
  return [...parts].filter((p) => lstatSync(p, { throwIfNoEntry: false }));
}

/**
 * Installs `pkg`@`to`, a version that is the native program alone; the caller
 * has the install lock. Once it is known to start here, `begin` is called with
 * the version, and it is installed. Returns `{ version, hybrid, why, again }`:
 * `why` it is not installed (slack is then as it was), and whether trying it
 * `again` by itself is safe. `hybrid`: it is no such version, nothing was done.
 */
async function installNative({ install, pkg, to, file, env, stdio, begin }) {
  const { manager, root } = install;
  const trial = `${file}.trial`;
  const kept = `${file}.kept`;
  const had = versionAt(root);
  const command = commandOf(install, env);
  let version = to;
  let keep = false;
  // Asked to end, this goes on until slack starts again; what it runs may well end.
  let stop = false;
  for (const signal of ["SIGINT", "SIGTERM", "SIGHUP"]) process.on(signal, () => (stop = true));
  try {
    for (const dir of [trial, kept]) {
      rmSync(dir, { recursive: true, force: true });
      mkdirSync(dir, { recursive: true });
    }
    // With the user's own package manager and settings: the same registry, and
    // the real install then finds the downloads in the manager's cache.
    writeFileSync(path.join(trial, "package.json"), "{}");
    run(`${manager} add ${pkg}@${to} --ignore-scripts${TRIAL_FLAGS[manager]}`, trial, env, "ignore", 3);
    const tried = path.join(trial, "node_modules", pkg);
    const triedVersion = versionAt(tried);
    const identified = exactVersion(triedVersion);
    if (identified) {
      version = triedVersion;
      if (!nativeOnly(JSON.parse(readFileSync(path.join(tried, "package.json"), "utf8")))) return { version, hybrid: true, again: true };
    }
    if (!identified || !hasNative(tried, env)) return { version, why: `its native program for ${KEY} could not be fetched and started, so nothing was installed`, again: true };
    // pnpm changes nothing in place: it makes a new directory and switches to it at the end.
    const parts = manager === "pnpm" ? [] : partsOf(install, command);
    parts.forEach((part, i) => cpSync(part, path.join(kept, String(i)), { recursive: true, verbatimSymlinks: true }));
    await new Promise((r) => setImmediate(r));
    if (stop) return { version, why: "stopped, so nothing was installed", again: true };
    const line = installCommand(manager, `${pkg}@${version}`);
    begin(version, line);
    const code = run(line, path.dirname(file), env, stdio, 5);
    const says = slackSays(command, root, path.dirname(file), env);
    if (says?.includes(version)) return { version };
    if (says !== null) return { version, why: `${manager} ended with ${code}, and slack is as it was`, again: code !== 0 };
    if (manager === "pnpm") run(`${installCommand(manager, `${pkg}@${had}`)} --offline`, path.dirname(file), env, "ignore", 1);
    parts.forEach((part, i) => {
      const copy = path.join(kept, String(i));
      try {
        rmSync(part, { recursive: true, force: true });
        try {
          renameSync(copy, part);
        } catch {
          cpSync(copy, part, { recursive: true, verbatimSymlinks: true });
        }
      } catch {}
    });
    if (slackSays(command, root, path.dirname(file), env) !== null) return { version, why: `it did not start after the install, so ${had} was put back` };
    keep = true;
    return { version, why: `it did not start after the install, and ${had} could not be put back; run: ${installCommand(manager, `${pkg}@${had}`)}` };
  } catch (e) {
    // Only what comes before the install throws.
    return { version, why: `${e instanceof Error ? e.message : e}, so nothing was installed`, again: true };
  } finally {
    for (const dir of keep ? [trial] : [trial, kept]) {
      try {
        rmSync(dir, { recursive: true, force: true });
      } catch {}
    }
    rmSync(`${file}.install-lock`, { force: true });
  }
}

/**
 * The background check where the native program is there and `manifest` is a
 * native-only version. It records what updates.mjs's `check` does, but the
 * version only at the end, and never the package manager's command: the notice
 * of a slack that runs meanwhile would name it, and it checks nothing.
 */
async function nativeCheck(options, install, manifest) {
  const { pkg, tool, current, root, env } = options;
  const { version } = manifest;
  if (compareVersions(version, current) <= 0) return check({ ...options, auto: false, fetchImpl: answering(manifest) });
  const file = stateFile(tool, env, process.platform, root);
  const before = readState(file);
  const now = String(Date.now());
  let text = before.latest === version && before.command?.startsWith(UPGRADE) ? before.command : UPGRADE;
  // Also in place of a command an earlier check left there.
  writeState(file, { ...before, attempted: now, command: text });
  const deprecated = (await manifestOf(pkg, current, env))?.deprecated;
  const result = {};
  if (
    // Each version once, so the state has to hold that it was tried.
    options.auto && before.tried !== version && readState(file).attempted === now &&
    compareVersions(version, versionAt(root) ?? current) > 0 && canUpdate(install) && takeLock(file)
  ) {
    const begin = () => writeState(file, { ...readState(file), tried: version });
    const { why: problem, again, hybrid } = await installNative({ install, pkg, to: version, file, env, stdio: "ignore", begin });
    const why = failure(hybrid ? "the trial package differs from the native-only manifest, so nothing was installed" : problem, options.leftOut);
    // writeState leaves out what is undefined.
    Object.assign(result, why ? { failed: `${now} ${why}` } : { installed: version, failed: undefined });
    if (!again) result.tried = version;
    text = why ? `${UPGRADE} (${why})` : UPGRADE;
  }
  const state = {
    ...readState(file), attempted: now, checked: now, latest: version, command: text, ...result,
    deprecated: typeof deprecated === "string" ? deprecated : "", deprecatedVersion: typeof deprecated === "string" && deprecated ? current : "",
  };
  if (text === UPGRADE) writeState(file, state);
  else recordHow(file, before, state, text);
  return state;
}

// Keep the user's original arguments for the two "latest" freshness checks,
// including the one under the install lock. Only the package manager gets the
// exact version we inspected. A moving tag must never bypass the trial.
function pinnedUpgrade(options, to, manifest) {
  const fetchImpl = to === "latest" ? answering(manifest) : options.fetchImpl;
  return upgrade({ ...options, pinnedVersion: manifest.version, fetchImpl });
}

/** `slack upgrade` where the native program is there; `manifest` is what the registry says of `to`, or null. */
async function nativeUpgrade(options, install, to, manifest, say) {
  const { pkg, tool, current, root, args, env } = options;
  const file = stateFile(tool, env, process.platform, root);
  if (args.includes("--check")) {
    const out = { write: (text) => process.stdout.write(text.startsWith("Update: ") ? `Update: ${UPGRADE}\n` : text) };
    const code = await upgrade({ ...options, out, fetchImpl: answering(manifest) });
    writeState(file, { ...readState(file), command: UPGRADE });
    return code;
  }
  if (!canUpdate(install)) {
    say(`${path.dirname(install.root)} is not writable by you. Run: ${installCommand(install.manager, `${pkg}@${manifest?.version ?? to}`)}`);
    return 1;
  }
  mkdirSync(path.dirname(file), { recursive: true });
  if (!takeLock(file)) {
    say("an update is being installed in the background; waiting for it…");
    const until = Date.now() + 5 * 60 * 1000;
    let mine = false;
    while (!mine && Date.now() < until) {
      await new Promise((r) => setTimeout(r, 1000));
      mine = takeLock(file);
    }
    if (!mine) {
      say("the background install is still running; try again in a few minutes.");
      return 1;
    }
  }
  // A background install may have done it meanwhile, waited for or not.
  if (manifest && versionAt(root) === manifest.version) {
    rmSync(`${file}.install-lock`, { force: true });
    say(`${manifest.version} is installed; it runs from the next start.`);
    return 0;
  }
  say(`trying ${pkg}@${manifest?.version ?? to} in the cache directory first; this may take a few minutes…`);
  const begin = (_, line) => process.stderr.write(`Running: ${line}\n`);
  const { version, hybrid, why, again } = await installNative({ install, pkg, to: manifest?.version ?? to, file, env, stdio: "inherit", begin });
  if (hybrid) return pinnedUpgrade(options, to, { version });
  if (why) {
    // The background check does not try it once more.
    if (!again) writeState(file, { ...readState(file), tried: version });
    say(`${version} is not installed: ${failure(why, options.leftOut)}; this is ${versionAt(root) ?? current}.`);
    return 1;
  }
  const now = readState(file);
  writeState(file, { ...now, installed: version, notified: now.checked ?? "" });
  return 0;
}

// ─── the guarded check, start and upgrade ─────────────────────────────────

/** updates.mjs `check`, which leaves out a version this copy could not run. */
async function guardedCheck(given) {
  const { env, blocked, leftOut } = updateEnv();
  if (blocked) return {};
  const options = { ...given, env, leftOut: leftOut ?? given.leftOut };
  const { pkg, tool, current, root } = options;
  const install = findGlobalInstall(root, env);
  if (!install) return check(options);
  const manifest = await manifestOf(pkg, "latest", env);
  if (hasNative(root, env)) return nativeOnly(manifest) ? nativeCheck(options, install, manifest) : check({ ...options, fetchImpl: answering(manifest) });
  const file = stateFile(tool, env, process.platform, root);
  const before = readState(file);
  const runs = manifest !== null && hasJavaScript(manifest);
  const state = await check({ ...options, auto: options.auto && runs, fetchImpl: answering(manifest) });
  if (outOfReach(manifest, current)) recordHow(file, before, state, missing(howToGetIt(install, pkg, current, manifest)));
  return state;
}

/** Schedule exactly once. The day can turn between two calls to due(). */
export function guardedOnStart(options) {
  return onStart({ ...options, checkScript: "update-guard.mjs" });
}

/**
 * `slack upgrade` from the JavaScript: this file, started as the native binary
 * starts it, in the state directory and with what updates.mjs allows. This
 * process may hold a file's values, which its own requests would follow.
 */
export async function guardedUpgrade(options) {
  const { pkg, tool, current, root, args = [] } = options;
  const { env, blocked, leftOut } = updateEnv();
  // Nothing is installed then, and updates.mjs says why.
  if (blocked || !findGlobalInstall(root, env)) return upgrade(options);
  let cwd;
  try {
    cwd = path.dirname(stateFile(tool, env, process.platform, root));
    mkdirSync(cwd, { recursive: true });
  } catch (e) {
    process.stderr.write(`${tool} upgrade: no cache directory to work in (${e instanceof Error ? e.message : e}). Nothing was done.\n`);
    return 1;
  }
  const copy = ["--package", pkg, "--tool", tool, "--current", current, "--root", root];
  if (leftOut) copy.push("--left-out", leftOut);
  const script = path.join(root, "update-guard.mjs");
  const install = !args.some((arg) => ["--check", "--help", "-h"].includes(arg));
  return spawnSync(process.execPath, [script, "upgrade", ...copy, ...args], { stdio: "inherit", windowsHide: true, cwd, env: childEnv(env, { install }) }).status ?? 1;
}

/**
 * updates.mjs `upgrade`, which refuses a version this copy could not run,
 * unless `--to` names that very version.
 */
async function upgradeHere(given) {
  const { env, blocked, leftOut } = updateEnv();
  if (blocked) return upgrade(given);
  const options = { ...given, env, leftOut: leftOut ?? given.leftOut };
  const { pkg, tool, current, root } = options;
  const install = findGlobalInstall(root, env);
  const args = options.args.flatMap((a) => (a.startsWith("--to=") ? ["--to", a.slice(5)] : [a]));
  const checkOnly = args.includes("--check");
  const at = args.indexOf("--to");
  const to = at < 0 || checkOnly ? "latest" : (args[at + 1] ?? "");
  // What is no version or dist-tag is updates.mjs's to refuse.
  if (!install || args.includes("--help") || args.includes("-h") || !/^[0-9A-Za-z][0-9A-Za-z.+-]*$/.test(to)) return upgrade(options);
  const say = (text) => process.stderr.write(`${tool} upgrade: ${text}\n`);
  const manifest = await manifestOf(pkg, to, env);
  if (hasNative(root, env)) {
    // Without a manifest the package manager may still reach a registry of its own.
    if (checkOnly && !nativeOnly(manifest)) return upgrade({ ...options, fetchImpl: answering(manifest) });
    if (manifest && (!nativeOnly(manifest) || (to === "latest" && compareVersions(manifest.version, current) <= 0))) {
      return pinnedUpgrade(options, to, manifest);
    }
    return nativeUpgrade({ ...options, args }, install, to, manifest, say);
  }
  if (checkOnly || (manifest && to === "latest" && compareVersions(manifest.version, current) <= 0)) {
    if (!outOfReach(manifest, current)) return upgrade({ ...options, fetchImpl: answering(manifest) });
    const file = stateFile(tool, env, process.platform, root);
    const before = readState(file);
    // Without its last line, the command that would install this version.
    const out = { write: (text) => text.startsWith("Update: ") || process.stdout.write(text) };
    const code = await upgrade({ ...options, out, fetchImpl: answering(manifest) });
    const how = howToGetIt(install, pkg, current, manifest);
    recordHow(file, before, readState(file), missing(how));
    say(`${manifest.version} needs the native program, which is missing here. ${how}`);
    return code;
  }
  if (!manifest) {
    say(`could not read what the registry says of ${pkg}@${to}, so nothing was installed; this is ${current}.`);
    return 1;
  }
  const { version } = manifest;
  if (!hasJavaScript(manifest) && version !== to) {
    say(`${version} needs the native program, which is missing here, so it was not installed; this stays ${current}.`);
    say(howToGetIt(install, pkg, current, manifest));
    say(`To install it all the same: slack upgrade --to ${version}`);
    return 1;
  }
  if (manifest.rustify?.mode === "native") say(`${version} needs the native program, which is missing here: slack will not start without it.`);
  // upgrade also records `latest` and the command for it. One this copy could
  // not run is left out: the background check records that one.
  const latest = to === "latest" ? manifest : await manifestOf(pkg, "latest", env);
  return upgrade({ ...options, pinnedVersion: version, fetchImpl: answering(outOfReach(latest, current) ? null : latest) });
}

// Run only as `<runtime> update-guard.mjs <check|upgrade> …`, as updates.mjs is, never when bundled into another file.
const self = fileURLToPath(import.meta.url);
if (path.basename(self) === "update-guard.mjs" && process.argv[1] && path.basename(process.argv[1]) === "update-guard.mjs") {
  const [action, ...args] = process.argv.slice(2);
  const option = (name) => args[args.indexOf(name) + 1];
  const copy = { pkg: option("--package"), tool: option("--tool"), current: option("--current"), root: option("--root") };
  // Both entry points append internal flags after the root and before any
  // arguments the user gave to `upgrade`.
  const rest = args.slice(args.indexOf("--root") + 2);
  const auto = action === "check" && rest[0] === "--auto";
  if (auto) rest.shift();
  if (rest[0] === "--left-out") copy.leftOut = rest.splice(0, 2)[1];
  const done = action === "upgrade" ? upgradeHere({ ...copy, args: rest }) : guardedCheck({ ...copy, auto }).then(() => 0);
  done.then((code) => process.exit(code), () => process.exit(1));
}
