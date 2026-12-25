// The last 2.6.x: what follows it runs as the native program alone, without
// the JavaScript this version falls back to. So the JavaScript, which is what
// runs where the native program is missing, updates through this file: there,
// a version is installed only when its registry manifest says it still has
// JavaScript commands. updates.mjs stays rustify's template, and does the
// rest. The native binary starts updates.mjs itself: it is there, so nothing
// has to be held back.

import { spawnSync } from "node:child_process";
import { readFileSync, realpathSync } from "node:fs";
import { createRequire } from "node:module";
import path from "node:path";
import { fileURLToPath } from "node:url";
import {
  check, childEnv, compareVersions, due, findGlobalInstall, installCommand, installedCopy, level, noticeFor, packageRoot, parseVersion,
  readState, spawnCheck, stateFile, upgrade, versionAt, writeState,
} from "./updates.mjs";

const KEY = `${process.platform === "android" ? "linux" : process.platform}-${process.arch}`;

/** Whether the native program this copy was installed with is there and starts. */
function hasNative(root, env) {
  try {
    const own = realpathSync(root);
    const { name, rustify } = JSON.parse(readFileSync(path.join(own, "package.json"), "utf8"));
    const dir = path.dirname(createRequire(path.join(own, "package.json")).resolve(`${name}-${KEY}/package.json`));
    const file = path.join(dir, "bin", rustify.bins.slack + (process.platform === "win32" ? ".exe" : ""));
    // Off, so that asking does not start a check of its own.
    const quiet = { ...childEnv(env), SLACK_HUB_UPDATES: "off" };
    return spawnSync(file, ["--version"], { stdio: "ignore", timeout: 10_000, windowsHide: true, env: quiet }).status === 0;
  } catch {
    return false;
  }
}

/** What the registry (the one updates.mjs asks) says of `pkg`@`to`; null when that cannot be read. */
async function manifestOf(pkg, to, env) {
  try {
    const registry = env.npm_config_registry || env.NPM_CONFIG_REGISTRY || "https://registry.npmjs.org/";
    const res = await fetch(`${registry.replace(/\/?$/, "/")}${pkg}/${encodeURIComponent(to)}`, {
      signal: AbortSignal.timeout(15_000),
      headers: { accept: "application/json" },
    });
    const manifest = res.ok ? await res.json() : null;
    return typeof manifest?.version === "string" && parseVersion(manifest.version) ? manifest : null;
  } catch {
    return null;
  }
}

/** updates.mjs's fetch, with `manifest` as the answer for `latest`: what is installed is what was looked at. */
const answering = (manifest) => (url, init) =>
  String(url).endsWith("/latest") ? Promise.resolve({ ok: manifest !== null, json: async () => manifest }) : fetch(url, init);

const hasJavaScript = (manifest) => manifest.rustify?.mode === "hybrid";

/** How this copy gets the native program: the version it is, installed again with its optional dependencies. */
function howToGetIt(install, pkg, current, manifest) {
  if (!manifest.optionalDependencies?.[`${pkg}-${KEY}`]) return `There is none for ${KEY}.`;
  const command = installCommand(install.manager, `${pkg}@${current}`);
  return `To get it, turn optional dependencies on and run: ${install.manager === "npm" ? `${command} --include=optional` : command}`;
}

/** Whether `manifest` is of a version newer than `current` that this copy could not run. */
const outOfReach = (manifest, current) => manifest !== null && !hasJavaScript(manifest) && compareVersions(manifest.version, current) > 0;

/**
 * Puts how to get the native program where updates.mjs's `check` has just
 * recorded the install command: the notice ends with it. Said once for each
 * version, not once a day; `before` is the state before that check.
 */
function recordHow(file, before, state, how) {
  state.command = `it needs the native program, which is missing here. ${how}`;
  if (before.latest === state.latest && before.command === state.command && before.notified === before.checked) state.notified = state.checked;
  writeState(file, state);
}

/** updates.mjs `check`, which leaves out a version this copy could not run. */
export async function guardedCheck(options) {
  const { pkg, tool, current, root, env = process.env } = options;
  const install = findGlobalInstall(root, env);
  if (!install || hasNative(root, env)) return check(options);
  const manifest = await manifestOf(pkg, "latest", env);
  const file = stateFile(tool, env, process.platform, root);
  const before = readState(file);
  const runs = manifest !== null && hasJavaScript(manifest);
  const state = await check({ ...options, auto: options.auto && runs, fetchImpl: answering(manifest) });
  if (outOfReach(manifest, current)) recordHow(file, before, state, howToGetIt(install, pkg, current, manifest));
  return state;
}

/**
 * updates.mjs `onStart`, whose check is the guarded one. It does not call
 * onStart, which starts updates.mjs's own check whenever it finds one due,
 * also where the state could not be written or read.
 */
export function guardedOnStart(options) {
  const { pkg, tool, from, level: fallback } = options;
  try {
    const lvl = level(tool, fallback);
    const root = packageRoot(from, pkg);
    const current = lvl !== "off" && installedCopy(root) ? versionAt(root) : null;
    if (!current) return;
    const file = stateFile(tool, process.env, process.platform, root);
    const state = readState(file);
    if (due(state)) {
      writeState(file, { ...state, attempted: String(Date.now()) });
      spawnCheck({ runtime: process.execPath, script: path.join(root, "update-guard.mjs"), pkg, tool, current, root, auto: lvl === "auto" });
    }
    if (!process.stderr.isTTY) return;
    // From the state as it is at the end of the run, as onStart does.
    process.once("exit", () => {
      try {
        const now = readState(file);
        const text = now.notified === now.checked ? null : noticeFor({ tool, current, state: now });
        if (!text) return;
        process.stderr.write(`${text}\n`);
        writeState(file, { ...now, notified: now.checked });
      } catch {}
    });
  } catch {}
}

/**
 * updates.mjs `upgrade`, which refuses a version this copy could not run,
 * unless `--to` names that very version.
 */
export async function guardedUpgrade(options) {
  const { pkg, tool, current, root, args } = options;
  const env = process.env;
  const install = findGlobalInstall(root, env);
  const checkOnly = args.includes("--check");
  const at = args.indexOf("--to");
  const to = at < 0 || checkOnly ? "latest" : (args[at + 1] ?? "");
  // What is no version or dist-tag is updates.mjs's to refuse.
  if (!install || !/^[0-9A-Za-z][0-9A-Za-z.+-]*$/.test(to) || hasNative(root, env)) return upgrade(options);
  const say = (text) => process.stderr.write(`${tool} upgrade: ${text}\n`);
  const manifest = await manifestOf(pkg, to, env);
  if (checkOnly || (manifest && to === "latest" && compareVersions(manifest.version, current) <= 0)) {
    if (!outOfReach(manifest, current)) return upgrade({ ...options, fetchImpl: answering(manifest) });
    const file = stateFile(tool, env, process.platform, root);
    const before = readState(file);
    // Without its last line, the command that would install this version.
    const out = { write: (text) => text.startsWith("Update: ") || process.stdout.write(text) };
    const code = await upgrade({ ...options, out, fetchImpl: answering(manifest) });
    const how = howToGetIt(install, pkg, current, manifest);
    recordHow(file, before, readState(file), how);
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
  return upgrade({ ...options, args: ["--to", version], fetchImpl: answering(outOfReach(latest, current) ? null : latest) });
}

// Run only as `<runtime> update-guard.mjs check …` (spawnCheck), never when bundled into another file.
const self = fileURLToPath(import.meta.url);
if (path.basename(self) === "update-guard.mjs" && process.argv[1] && path.basename(process.argv[1]) === "update-guard.mjs") {
  const option = (name) => process.argv[process.argv.indexOf(name) + 1];
  guardedCheck({
    pkg: option("--package"), tool: option("--tool"), current: option("--current"), root: option("--root"), auto: process.argv.includes("--auto"),
  }).then(() => process.exit(0), () => process.exit(1));
}
