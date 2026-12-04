// slack-term → slack-hub rename: new names win, old ones still read.
import { describe, expect, test } from "./harness.ts";
import { mkdirSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { detectPackageManager, hubEnv, namedDir, renameNotice, scopeDirIn } from "../ts/brand.ts";

describe("brand", () => {
  test("hubEnv: SLACK_HUB_* wins, SLACK_TERM_* is the fallback", () => {
    expect(hubEnv("LANG", { SLACK_HUB_LANG: "en", SLACK_TERM_LANG: "ja" })).toBe("en");
    expect(hubEnv("LANG", { SLACK_TERM_LANG: "ja" })).toBe("ja");
    expect(hubEnv("LANG", {})).toBeUndefined();
  });

  test("namedDir / scopeDirIn: the legacy dir only when it alone exists", () => {
    const d = mkdtempSync(join(tmpdir(), "brand-"));
    expect(namedDir(d)).toBe(join(d, "slack-hub"));
    expect(scopeDirIn(d)).toBe(join(d, ".slack-hub"));
    mkdirSync(join(d, "slack-term")); mkdirSync(join(d, ".slack-term"));
    expect(namedDir(d)).toBe(join(d, "slack-term"));
    expect(scopeDirIn(d)).toBe(join(d, ".slack-term"));
    mkdirSync(join(d, "slack-hub")); mkdirSync(join(d, ".slack-hub"));
    expect(namedDir(d)).toBe(join(d, "slack-hub"));
    expect(scopeDirIn(d)).toBe(join(d, ".slack-hub"));
  });

  test("renameNotice: only under the old package name, silenced by env", () => {
    expect(renameNotice("slack-term", {})).toContain("using the package manager that installed it");
    expect(renameNotice("slack-term", { SLACK_HUB_NO_RENAME_NOTICE: "1" })).toBeUndefined();
    expect(renameNotice("slack-term", { SLACK_TERM_NO_RENAME_NOTICE: "1" })).toBeUndefined();
    expect(renameNotice("slack-hub", {})).toBeUndefined();
  });
});

describe("package manager migration guidance", () => {
  test("Bun global installs do not recommend npm, even from an npm project script", () => {
    const context = { modulePath: "/home/alice/.bun/install/global/node_modules/slack-term/ts/cli.ts" };
    const env = { npm_config_user_agent: "npm/11.0.0 node/v22.0.0" };
    expect(detectPackageManager(env, context)).toEqual({ manager: "bun", scope: "global" });
    expect(renameNotice("slack-term", env, context)).toContain("bun remove -g slack-term && bun add -g slack-hub");
  });

  test("custom Bun directories and Windows paths", () => {
    expect(detectPackageManager({ BUN_INSTALL: "/opt/tools" }, { modulePath: "/opt/tools/install/global/node_modules/slack-term/dist/cli.js" })).toEqual({ manager: "bun", scope: "global" });
    expect(detectPackageManager({ BUN_INSTALL_GLOBAL_DIR: "/opt/global" }, { modulePath: "/opt/global/node_modules/slack-term/ts/cli.ts" })).toEqual({ manager: "bun", scope: "global" });
    expect(renameNotice("slack-term", {}, { modulePath: "C:\\Users\\alice\\.bun\\install\\global\\node_modules\\slack-term\\ts\\cli.ts" })).toContain("bun add -g slack-hub");
  });

  test("pnpm global installs, including a realpathed store and original entry path", () => {
    const env = { PNPM_HOME: "/opt/tools" };
    const context = { modulePath: "/opt/tools/store/v11/links/@/slack-term/1.0.0/hash/node_modules/slack-term/ts/cli.ts",
      entryPath: "/opt/tools/bin/../global/v11/hash/node_modules/slack-term/ts/cli.ts" };
    expect(detectPackageManager(env, context)).toEqual({ manager: "pnpm", scope: "global" });
    expect(renameNotice("slack-term", env, context)).toContain("pnpm remove -g slack-term && pnpm add -g slack-hub");
    expect(detectPackageManager({}, { modulePath: "/home/alice/.local/share/pnpm/global/5/node_modules/.pnpm/slack-term@1.0.0/node_modules/slack-term/ts/cli.ts" })).toEqual({ manager: "pnpm", scope: "global" });
  });

  test("npm global installs beat the fact that Bun happens to be installed", () => {
    const context = { modulePath: "/usr/local/lib/node_modules/slack-term/ts/cli.ts" };
    const env = { BUN_INSTALL: "/home/alice/.bun", npm_config_user_agent: "bun/1.4.4" };
    expect(renameNotice("slack-term", env, context)).toContain("npm uninstall -g slack-term && npm install -g slack-hub");
    expect(detectPackageManager({}, { modulePath: "C:\\Users\\alice\\AppData\\Roaming\\npm\\node_modules\\slack-term\\ts\\cli.ts" })).toEqual({ manager: "npm", scope: "global" });
  });

  test("yarn classic global and proven project-local dependencies", () => {
    expect(renameNotice("slack-term", {}, { modulePath: "/home/alice/.config/yarn/global/node_modules/slack-term/ts/cli.ts" })).toContain("yarn global remove slack-term && yarn global add slack-hub");
    for (const manager of ["bun", "pnpm", "npm", "yarn"]) {
      const env = { npm_config_user_agent: `${manager}/1.0.0`, npm_package_json: "/app/package.json" };
      const notice = renameNotice("slack-term", env, { modulePath: "/app/node_modules/slack-term/ts/cli.ts" });
      expect(notice).toContain(manager === "npm" ? "npm uninstall slack-term && npm install slack-hub" : `${manager} remove slack-term && ${manager} add slack-hub`);
      expect(notice).not.toContain(" -g ");
    }
  });

  test("caller metadata is a fallback, not evidence that a package is global", () => {
    expect(detectPackageManager({ npm_config_user_agent: "pnpm/12.0.0 npm/?", npm_config_global: "true" })).toEqual({ manager: "pnpm", scope: "global" });
    expect(renameNotice("slack-term", { npm_execpath: "/tools/pnpm.cjs" })).toContain("use pnpm to replace");
    expect(renameNotice("slack-term", { npm_config_user_agent: "yarn/4.0.0", npm_config_global: "true" })).not.toContain("yarn global");
    expect(detectPackageManager({ BUN_INSTALL: "/home/alice/.bun", PNPM_HOME: "/tools/pnpm" })).toBeUndefined();
  });

  test("unknown layouts stay neutral, and normal/link installs stay quiet", () => {
    const notice = renameNotice("slack-term", {}, { modulePath: "/app/node_modules/slack-term/ts/cli.ts" });
    expect(notice).toContain("using the package manager that installed it");
    expect(notice).not.toContain("npm uninstall");
    expect(renameNotice("slack-hub", { npm_config_user_agent: "bun/1.4.4" })).toBeUndefined();
    expect(renameNotice("slack-term", { SLACK_HUB_NO_RENAME_NOTICE: "yes" }, { modulePath: "/home/alice/.bun/install/global/node_modules/slack-term/ts/cli.ts" })).toBeUndefined();
  });
});

describe("globalScopeDir: a slack-hub dir without settings.yml does not hide slack-term's", () => {
  test("legacy settings win until slack-hub has its own", async () => {
    const { globalScopeDir } = await import("../ts/scope.ts");
    const { writeFileSync } = await import("node:fs");
    const prev = { HOME: process.env.HOME, H: process.env.SLACK_HUB_HOME, T: process.env.SLACK_TERM_HOME };
    const home = mkdtempSync(join(tmpdir(), "scope-home-"));
    try {
      process.env.HOME = home;
      delete process.env.SLACK_HUB_HOME;
      delete process.env.SLACK_TERM_HOME;
      mkdirSync(join(home, ".config", "slack-term"), { recursive: true });
      writeFileSync(join(home, ".config", "slack-term", "settings.yml"), "identities: {}\n");
      mkdirSync(join(home, ".config", "slack-hub"), { recursive: true });
      expect(globalScopeDir(home)).toBe(join(home, ".config", "slack-term"));
      writeFileSync(join(home, ".config", "slack-hub", "unrelated.env"), "X=1\n");
      expect(globalScopeDir(home)).toBe(join(home, ".config", "slack-term"));
      writeFileSync(join(home, ".config", "slack-hub", "settings.yml"), "identities: {}\n");
      expect(globalScopeDir(home)).toBe(join(home, ".config", "slack-hub"));
      process.env.SLACK_HUB_HOME = "";
      process.env.SLACK_TERM_HOME = join(home, "ignored");
      expect(globalScopeDir(home)).toBe("");
      delete process.env.SLACK_HUB_HOME;
      process.env.SLACK_TERM_HOME = "";
      expect(globalScopeDir(home)).toBe("");
      process.env.SLACK_HUB_HOME = join(home, "explicit");
      expect(globalScopeDir(home)).toBe(join(home, "explicit"));
    } finally {
      rmSync(home, { recursive: true, force: true });
      for (const [k, v] of [["HOME", prev.HOME], ["SLACK_HUB_HOME", prev.H], ["SLACK_TERM_HOME", prev.T]] as const) {
        if (v === undefined) delete process.env[k];
        else process.env[k] = v;
      }
    }
  });
});
