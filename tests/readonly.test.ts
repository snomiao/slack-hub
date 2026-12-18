// Read-only workspaces (ts/readonly.ts): the HTTP-layer allow-list, the
// command classifier, and the profiles.json side (ts/profiles.ts). The CLI
// end to end, TypeScript against Rust, is tests/parity/readonly.test.ts.
import { afterEach, beforeEach, describe, expect, test, vi } from "./harness.ts";
import { mkdtempSync, mkdirSync, readFileSync, readdirSync, rmSync, statSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import {
  READ_METHODS, ReadonlyError, armReadonly, commandLabel, disarmReadonly, guardMethod, guardWrite,
  isReadMethod, rawCommand, readonlyMessage, readonlyRefusesCommand, readonlyWorkspace,
} from "../ts/readonly.ts";
import { isReadonlyProfile, listProfiles, readonlyProfileFor, resolveToken, setReadonly } from "../ts/profiles.ts";
import { authScopes, createDraft, deleteMessage, editMessage, history, listDrafts, pinsAdd, reactionAdd, reactionRemove, send, uploadFile } from "../ts/slack.ts";

const MSG = 'Error: workspace "acme" is read-only (profiles.json "readonly": true); refusing chat.postMessage.';

describe("the allow-list", () => {
  test("reads pass, a ?query is ignored", () => {
    for (const m of ["auth.test", "conversations.history", "conversations.replies", "search.messages", "users.info?user=U00000001"]) {
      expect(isReadMethod(m)).toBe(true);
    }
  });
  test("every write method the CLI uses is off the list", () => {
    for (const m of [
      "chat.postMessage", "chat.update", "chat.delete", "chat.scheduleMessage", "chat.deleteScheduledMessage",
      "reactions.add", "reactions.remove", "pins.add", "files.getUploadURLExternal", "files.completeUploadExternal",
      "conversations.create", "conversations.invite", "conversations.rename", "conversations.join",
      "saved.add", "saved.update", "saved.delete", "drafts.create", "drafts.update", "drafts.delete",
      "slackLists.create", "slackLists.items.create", "slackLists.items.update", "slackLists.access.set",
      "agents.sessions.setStatus", "agents.sessions.rename",
    ]) {
      expect(isReadMethod(m)).toBe(false);
    }
  });
  test("an unknown or new method is a write", () => {
    expect(isReadMethod("brandNew.method")).toBe(false);
    expect(isReadMethod("users.profile.set")).toBe(false);
    expect(isReadMethod("")).toBe(false);
  });
  test("every listed method reads (by its verb)", () => {
    for (const m of READ_METHODS) expect(m).toMatch(/\.(test|info|list|get\w*|history|replies|members|open|boot|messages|all|files|conversations|lookupByEmail)$/);
  });
});

describe("the guard", () => {
  afterEach(() => disarmReadonly());

  test("does nothing until armed", () => {
    expect(readonlyWorkspace()).toBeUndefined();
    expect(() => guardMethod("chat.postMessage")).not.toThrow();
    expect(() => guardWrite("the upload")).not.toThrow();
  });
  test("armed, refuses a write with the one-line message", () => {
    armReadonly("acme");
    expect(readonlyWorkspace()).toBe("acme");
    expect(() => guardMethod("chat.postMessage")).toThrow(MSG);
    expect(() => guardMethod("conversations.history?channel=C00000001")).not.toThrow();
    let err: unknown;
    try { guardMethod("chat.postMessage"); } catch (e) { err = e; }
    expect(err).toBeInstanceOf(ReadonlyError);
    expect((err as ReadonlyError).workspace).toBe("acme");
    expect((err as ReadonlyError).what).toBe("chat.postMessage");
  });
  test("armed, refuses an unknown or new API method (allow-list, not deny-list)", () => {
    armReadonly("acme");
    expect(() => guardMethod("brandNew.write?x=1")).toThrow(readonlyMessage("acme", "brandNew.write"));
  });
  test("armed, guardWrite refuses whatever it is", () => {
    armReadonly("acme");
    expect(() => guardWrite("the upload")).toThrow(readonlyMessage("acme", "the upload"));
  });
  test("{ exit: true } prints the line and exits 1", () => {
    armReadonly("acme", { exit: true });
    const exit = vi.spyOn(process, "exit").mockImplementation(((code?: number) => { throw new Error(`exit ${code}`); }) as never);
    const err = vi.spyOn(console, "error").mockImplementation(() => {});
    try {
      expect(() => guardMethod("chat.postMessage")).toThrow("exit 1");
      expect(err).toHaveBeenCalledWith(MSG);
      expect(exit).toHaveBeenCalledWith(1);
    } finally {
      vi.restoreAllMocks();
    }
  });
});

describe("the Web API client, armed", () => {
  let calls: string[];
  beforeEach(() => {
    calls = [];
    vi.spyOn(globalThis, "fetch").mockImplementation(async (url) => {
      calls.push(String(url));
      return Response.json({ ok: true, messages: [], has_more: false, upload_url: "http://127.0.0.1:9/up", file_id: "F00000001" });
    });
    armReadonly("acme");
  });
  afterEach(() => {
    disarmReadonly();
    vi.restoreAllMocks();
  });

  const writes: [string, () => Promise<unknown>][] = [
    ["chat.postMessage", () => send("xoxp-fake", "C00000001", "hi")],
    ["chat.update", () => editMessage("xoxp-fake", "C00000001", "1700000000.000100", "hi")],
    ["chat.delete", () => deleteMessage("xoxp-fake", "C00000001", "1700000000.000100")],
    ["reactions.add", () => reactionAdd("xoxp-fake", "C00000001", "1700000000.000100", "eyes")],
    ["reactions.remove", () => reactionRemove("xoxp-fake", "C00000001", "1700000000.000100", "eyes")],
    ["pins.add", () => pinsAdd("xoxp-fake", "C00000001", "1700000000.000100")],
    ["drafts.create", () => createDraft("xoxc-fake", "C00000001", "hi", "xoxd-fake")],
  ];
  for (const [method, call] of writes) {
    test(`${method} is refused before any request`, async () => {
      await expect(call()).rejects.toThrow(readonlyMessage("acme", method));
      expect(calls).toEqual([]);
    });
  }
  test("an upload is refused at its first step, nothing sent", async () => {
    const dir = mkdtempSync(join(tmpdir(), "slack-readonly-up-"));
    try {
      const file = join(dir, "a.txt");
      writeFileSync(file, "x");
      await expect(uploadFile("xoxp-fake", "C00000001", file)).rejects.toThrow(readonlyMessage("acme", "files.getUploadURLExternal"));
      expect(calls).toEqual([]);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });
  test("reads still go out", async () => {
    await history("xoxp-fake", "C00000001", 5);
    await listDrafts("xoxc-fake", "xoxd-fake");
    await authScopes("xoxp-fake");
    expect(calls.map((u) => new URL(u).pathname.split("/").pop())).toEqual(["conversations.history", "drafts.list", "auth.test"]);
  });
});

describe("which commands are refused up front", () => {
  const no = {};
  test.each([
    [["send"]], [["reply"]], [["edit"]], [["tick"]], [["delete"]], [["react"]], [["upload"]], [["ask"]], [["poll"]], [["vote"]],
    [["schedule", "send"]], [["schedule", "rm"]], [["channel", "create"]], [["ch", "invite"]], [["channels", "rename"]],
    [["drafts", "new"]], [["drafts", "edit"]], [["drafts", "delete"]], [["lists", "create"]], [["lists", "set"]],
    [["pinlog", "new"]], [["pinlog", "pin"]], [["todo", "set"]], [["todo", "flag"]], [["todos", "add"]], [["todos", "rm"]],
    [["outbox", "flush"]], [["agent", "run"]], [["agent", "status"]],
  ])("%j writes", (path) => expect(readonlyRefusesCommand(path, no)).toBe(true));
  test.each([
    [["read"]], [["thread"]], [["search"]], [["news"]], [["channel", "ls"]], [["channel", "get"]], [["user", "ls"]], [["user", "get"]],
    [["download"]], [["files", "ls"]], [["auth", "ls"]], [["auth", "readonly"]], [["stream"]], [["tail"]], [["sent"]],
    [["outbox", "add"]], [["outbox", "ls"]], [["done"]], [["todo", "ls"]], [["mytodo", "ls"]], [["pinlog", "get"]], [["lists"]],
  ])("%j reads", (path) => expect(readonlyRefusesCommand(path, no)).toBe(false));
  test("modes", () => {
    expect(readonlyRefusesCommand(["inbox", "nudge"], {})).toBe(false);
    expect(readonlyRefusesCommand(["inbox", "nudge"], { eyes: true })).toBe(true);
    expect(readonlyRefusesCommand(["todo", "doctor"], {})).toBe(false);
    expect(readonlyRefusesCommand(["todo", "doctor"], { fix: true })).toBe(true);
    expect(readonlyRefusesCommand(["ask"], { ls: true })).toBe(false);
    expect(readonlyRefusesCommand(["ask"], { pending: true })).toBe(false);
    expect(readonlyRefusesCommand(["ask"], { pending: true, push: true })).toBe(true);
    expect(readonlyRefusesCommand(["react"], { remove: true })).toBe(true);
  });
  test("--async: the raw arguments, before yargs", () => {
    const r = rawCommand(["-w", "acme", "send", "#general", "hi", "--code", "x"]);
    expect(r).toEqual({ workspace: "acme", path: ["send", "#general"], flags: {} });
    expect(readonlyRefusesCommand(r.path, r.flags)).toBe(true);
    expect(rawCommand(["channel", "create", "x", "--workspace=other"])).toMatchObject({ workspace: "other", path: ["channel", "create"] });
    expect(rawCommand(["read", "-wacme"]).workspace).toBe("acme");
    expect(rawCommand(["read", "-w=acme"]).workspace).toBe("acme");
    const nudge = rawCommand(["inbox", "nudge", "--eyes"]);
    expect(readonlyRefusesCommand(nudge.path, nudge.flags)).toBe(true);
    const pending = rawCommand(["ask", "--pending"]);
    expect(readonlyRefusesCommand(pending.path, pending.flags)).toBe(false);
    expect(rawCommand(["read", "--", "-w", "acme"])).toEqual({ workspace: undefined, path: ["read"], flags: {} });
  });
  test("labels", () => {
    expect(commandLabel(["send"])).toBe("send");
    expect(commandLabel(["channel", "create"])).toBe("channel create");
    expect(commandLabel(["todos", "rm", 5])).toBe("todos rm");
  });
});

describe("profiles.json", () => {
  const keys = ["HOME", "SLACK_TOKEN", "SLACK_BOT_TOKEN", "SLACK_MCP_XOXP_TOKEN", "SLACK_WORKSPACE"];
  let saved: Record<string, string | undefined>;
  let home: string;
  let cwd: string;
  let origCwd: string;
  const path = () => join(home, ".config", "slack-cli", "profiles.json");
  const write = (store: unknown) => {
    mkdirSync(join(home, ".config", "slack-cli"), { recursive: true });
    writeFileSync(path(), JSON.stringify(store), { mode: 0o644 });
  };
  const STORE = {
    profiles: {
      acme: { token: "xoxp-acme-fake", team: "Acme", url: "https://acme.slack.com/", user: "alice", extra: { keep: [1, 2] } },
      other: { token: "xoxp-other-fake", team: "Other", url: "https://other.slack.com/", user: "bob", readonly: true },
    },
    users: { "alice@example.com": { cookie: "xoxd-fake" } },
    unknownTop: 1,
  };
  beforeEach(() => {
    saved = Object.fromEntries(keys.map((k) => [k, process.env[k]]));
    for (const k of keys) delete process.env[k];
    home = mkdtempSync(join(tmpdir(), "slack-readonly-home-"));
    cwd = join(home, "work");
    mkdirSync(cwd);
    process.env.HOME = home;
    origCwd = process.cwd();
    process.chdir(cwd);
  });
  afterEach(() => {
    process.chdir(origCwd);
    for (const k of keys) {
      if (saved[k] === undefined) delete process.env[k];
      else process.env[k] = saved[k];
    }
    rmSync(home, { recursive: true, force: true });
  });

  test("isReadonlyProfile fails closed", () => {
    expect(isReadonlyProfile({ readonly: true })).toBe(true);
    expect(isReadonlyProfile({ readonly: "yes" } as never)).toBe(true);
    expect(isReadonlyProfile({ readonly: 1 } as never)).toBe(true);
    expect(isReadonlyProfile({ readonly: false })).toBe(false);
    expect(isReadonlyProfile({ readonly: null } as never)).toBe(false);
    expect(isReadonlyProfile({})).toBe(false);
    expect(isReadonlyProfile(undefined)).toBe(false);
  });

  test("the selected profile: -w, SLACK_WORKSPACE, the lockfiles", () => {
    write(STORE);
    expect(readonlyProfileFor("other")).toBe("other");
    expect(readonlyProfileFor("acme")).toBeUndefined();
    process.env.SLACK_WORKSPACE = "other";
    expect(readonlyProfileFor()).toBe("other");
    delete process.env.SLACK_WORKSPACE;
    mkdirSync(join(home, ".slack-cli"));
    writeFileSync(join(home, ".slack-cli", "workspace"), "other\n");
    expect(readonlyProfileFor()).toBe("other");
    mkdirSync(join(cwd, ".slack-cli"));
    writeFileSync(join(cwd, ".slack-cli", "workspace"), "acme\n");
    expect(readonlyProfileFor()).toBeUndefined();
  });

  test("an env token equal to a read-only profile's token counts as that profile", () => {
    write(STORE);
    process.env.SLACK_TOKEN = "xoxp-other-fake";
    expect(readonlyProfileFor()).toBe("other");
    process.env.SLACK_TOKEN = "xoxp-somebody-else-fake";
    expect(readonlyProfileFor()).toBeUndefined();
    // -w wins over the env token, as in resolveToken.
    expect(readonlyProfileFor("other")).toBe("other");
  });

  test("no token, a missing profile: nothing, and nothing printed", () => {
    const err = vi.spyOn(console, "error").mockImplementation(() => {});
    try {
      expect(readonlyProfileFor()).toBeUndefined();
      write(STORE);
      expect(readonlyProfileFor("gone")).toBeUndefined();
      expect(readonlyProfileFor()).toBeUndefined(); // profiles, none selected
      process.env.SLACK_MCP_XOXP_TOKEN = "xoxp-legacy-fake"; // resolveToken would warn about it
      expect(readonlyProfileFor("other")).toBe("other");
      expect(err).not.toHaveBeenCalled();
    } finally {
      vi.restoreAllMocks();
    }
  });

  test("setReadonly sets and clears the flag, keeps every other field, 0600, atomically", () => {
    write(STORE);
    setReadonly("acme", true);
    const on = JSON.parse(readFileSync(path(), "utf8"));
    expect(on).toEqual({ ...STORE, profiles: { ...STORE.profiles, acme: { ...STORE.profiles.acme, readonly: true } } });
    if (process.platform !== "win32") expect(statSync(path()).mode & 0o777).toBe(0o600);
    expect(readdirSync(join(home, ".config", "slack-cli"))).toEqual(["profiles.json"]); // no temp file left
    expect(listProfiles().find((p) => p.name === "acme")?.profile.readonly).toBe(true);
    setReadonly("acme", false);
    setReadonly("other", false);
    const off = JSON.parse(readFileSync(path(), "utf8"));
    expect(off.profiles.acme).toEqual(STORE.profiles.acme);
    expect("readonly" in off.profiles.other).toBe(false);
    expect(off.users).toEqual(STORE.users);
    expect(off.unknownTop).toBe(1);
    // Still resolvable afterwards.
    expect(resolveToken("acme")).toBe("xoxp-acme-fake");
  });

  test("setReadonly on a missing profile throws and writes nothing", () => {
    write(STORE);
    const before = readFileSync(path(), "utf8");
    expect(() => setReadonly("gone", true)).toThrow("Profile not found: gone");
    expect(() => setReadonly("constructor", true)).toThrow("Profile not found: constructor");
    expect(readFileSync(path(), "utf8")).toBe(before);
  });
});
