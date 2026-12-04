// slack-term → slack-hub rename: new names win, old ones still read.
import { describe, expect, test } from "./harness.ts";
import { mkdirSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { hubEnv, namedDir, renameNotice, scopeDirIn } from "../ts/brand.ts";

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
    expect(renameNotice("slack-term", {})).toContain("npm install -g slack-hub");
    expect(renameNotice("slack-term", { SLACK_HUB_NO_RENAME_NOTICE: "1" })).toBeUndefined();
    expect(renameNotice("slack-term", { SLACK_TERM_NO_RENAME_NOTICE: "1" })).toBeUndefined();
    expect(renameNotice("slack-hub", {})).toBeUndefined();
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
