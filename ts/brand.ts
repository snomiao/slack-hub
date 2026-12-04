// The project was renamed slack-term → slack-hub. New names are written and
// preferred; the old ones are still read so existing installs keep working:
//
//   SLACK_HUB_<X> env vars       fall back to SLACK_TERM_<X>
//   .slack-hub/ scope dirs        an existing .slack-term/ is still found
//   ~/.config/slack-hub, ~/.slack-hub, $XDG_STATE_HOME/slack-hub
//                                 an existing slack-term one is used when the
//                                 slack-hub one does not exist yet
//
// The relay subprotocol is slack-hub-relay.v1; client and worker also accept
// the pre-rename slack-term-relay.v1 so either side can be upgraded first.
import { existsSync } from "node:fs";
import { join, posix } from "node:path";

export const NAME = "slack-hub";
export const LEGACY_NAME = "slack-term";
/** Per-directory state dir, and the legacy one still recognised. */
export const SCOPE_DIR = ".slack-hub";
export const LEGACY_SCOPE_DIR = ".slack-term";

/** `SLACK_HUB_<key>`, else the legacy `SLACK_TERM_<key>`. */
export function hubEnv(key: string, env: Record<string, string | undefined> = process.env): string | undefined {
  return env[`SLACK_HUB_${key}`] ?? env[`SLACK_TERM_${key}`];
}

/** `<parent>/<new>` unless only the legacy `<parent>/<old>` exists. */
export function preferExisting(path: string, legacyPath: string): string {
  return !existsSync(path) && existsSync(legacyPath) ? legacyPath : path;
}

/** `<base>/slack-hub`, or `<base>/slack-term` when only that one exists. */
export function namedDir(base: string): string {
  return preferExisting(join(base, NAME), join(base, LEGACY_NAME));
}

/** The scope dir in `parent`: .slack-hub, or a legacy .slack-term already there. */
export function scopeDirIn(parent: string): string {
  return preferExisting(join(parent, SCOPE_DIR), join(parent, LEGACY_SCOPE_DIR));
}

export type PackageManager = "bun" | "pnpm" | "npm" | "yarn";
export type InstallContext = { modulePath?: string; entryPath?: string };
export type PackageInstallation = { manager: PackageManager; scope: "global" | "local" | "unknown" };

function installPath(value: string | undefined): string | undefined {
  if (!value) return undefined;
  const path = posix.normalize(value.replace(/\\/g, "/")).replace(/\/$/, "");
  return /^[a-z]:\//i.test(path) ? path.toLowerCase() : path;
}

function inside(path: string, directory: string | undefined): boolean {
  const base = installPath(directory);
  return !!base && (path === base || path.startsWith(`${base}/`));
}

/** Installation paths beat the caller's package manager. In particular, Bun
 * being the CLI's runtime does not mean Bun installed the package. No files or
 * executables are inspected; unknown layouts get non-command guidance. */
export function detectPackageManager(
  env: Record<string, string | undefined>, context: InstallContext = {},
): PackageInstallation | undefined {
  const paths = [context.modulePath, context.entryPath].map(installPath).filter((p): p is string => !!p);
  const any = (test: (path: string) => boolean): boolean => paths.some(test);
  if (any((p) => /(?:^|\/)\.bun\/install\/global\//i.test(p)
    || inside(p, env.BUN_INSTALL_GLOBAL_DIR)
    || inside(p, env.BUN_INSTALL ? `${env.BUN_INSTALL}/install/global` : undefined))) return { manager: "bun", scope: "global" };
  if (any((p) => /(?:^|\/)\.?pnpm\/global\//i.test(p)
    || inside(p, env.PNPM_HOME ? `${env.PNPM_HOME}/global` : undefined))) return { manager: "pnpm", scope: "global" };
  if (any((p) => /(?:^|\/)yarn\/global\/node_modules\//i.test(p))) return { manager: "yarn", scope: "global" };
  if (any((p) => /(?:^|\/)lib\/node_modules\//i.test(p)
    || /(?:^|\/)appdata\/roaming\/npm\/node_modules\//i.test(p)
    || inside(p, env.npm_config_prefix ? `${env.npm_config_prefix}/node_modules` : undefined))) return { manager: "npm", scope: "global" };

  let manager: PackageManager | undefined;
  if (any((p) => /(?:^|\/)node_modules\/\.pnpm\//i.test(p)
    || /(?:^|\/)\.?pnpm\/store\//i.test(p)
    || /(?:^|\/)store\/v\d+\/links\//i.test(p)
    || inside(p, env.PNPM_HOME ? `${env.PNPM_HOME}/store` : undefined))) manager = "pnpm";
  else if (any((p) => /(?:^|\/)node_modules\/\.bun\//i.test(p) || /(?:^|\/)\.bun\/install\/cache\//i.test(p))) manager = "bun";
  else {
    const agent = /^(bun|pnpm|npm|yarn)\//i.exec(env.npm_config_user_agent ?? "")?.[1]?.toLowerCase();
    const executable = /(?:^|\/)(bun|pnpm|npm|yarn)(?:-cli)?(?:\.c?js|\.exe)?$/i.exec(installPath(env.npm_execpath) ?? "")?.[1]?.toLowerCase();
    manager = (agent ?? executable) as PackageManager | undefined;
  }
  if (!manager) return undefined;
  const project = installPath(env.npm_package_json);
  if (project && any((p) => inside(p, `${posix.dirname(project)}/node_modules`))) return { manager, scope: "local" };
  if (/^(1|true)$/i.test(env.npm_config_global ?? "") && (manager !== "yarn" || /^yarn\/1\./i.test(env.npm_config_user_agent ?? ""))) {
    return { manager, scope: "global" };
  }
  return { manager, scope: "unknown" };
}

function migrationCommand(installation: PackageInstallation | undefined): string {
  if (!installation) return "replace slack-term with slack-hub using the package manager that installed it";
  const { manager, scope } = installation;
  if (scope === "unknown") return `use ${manager} to replace slack-term with slack-hub`;
  if (manager === "yarn") {
    const prefix = scope === "global" ? "yarn global" : "yarn";
    return `${prefix} remove slack-term && ${prefix} add slack-hub`;
  }
  const flag = scope === "global" ? " -g" : "";
  return manager === "npm"
    ? `npm uninstall${flag} slack-term && npm install${flag} slack-hub`
    : `${manager} remove${flag} slack-term && ${manager} add${flag} slack-hub`;
}

/** Installed under the old npm name? CI still publishes each release as
 *  `slack-term` (toolchains may depend on the name), but it is NOT npm-deprecated,
 *  so installs stay quiet; instead the CLI says so on stderr, once per run.
 *  stdout is untouched; SLACK_HUB_NO_RENAME_NOTICE=1 silences it. */
export function renameNotice(pkgName: string, env: Record<string, string | undefined> = process.env, context: InstallContext = {}): string | undefined {
  if (pkgName !== LEGACY_NAME || /^(1|true|yes|on)$/i.test(hubEnv("NO_RENAME_NOTICE", env) ?? "")) return undefined;
  return "slack: [deprecated] the slack-term package is now slack-hub and will stop being published. "
    + `Switch: ${migrationCommand(detectPackageManager(env, context))} (same \`slack\` command, settings carry over). `
    + "Silence: SLACK_HUB_NO_RENAME_NOTICE=1";
}
