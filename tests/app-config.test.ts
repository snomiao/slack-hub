// App configuration tokens: rotation keeps exactly one live refresh token on
// disk (0600, atomic), concurrent users rotate once, secrets never reach
// output, and the manifest calls send what Slack expects.

import { describe, test, expect, beforeEach, afterEach } from "./harness.ts";
import { spawn } from "node:child_process";
import { createServer, type Server } from "node:http";
import { mkdtempSync, readFileSync, readdirSync, rmSync, statSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import {
  addRefreshToken, configAccessToken, describeStore, loadStore, manifestExport, manifestUpdate, manifestValidate,
  parseManifest, removeTeam, saveStore,
} from "../ts/appConfig.ts";

type Call = { url: string; auth?: string; form: Record<string, string> };

/** A fake Slack: tooling.tokens.rotate accepts only the newest refresh token
 *  and hands out the next pair, as the real one does. */
function fakeSlack(opts: { exp?: (n: number) => number; manifest?: unknown; fail?: Record<string, unknown>; noTeam?: boolean } = {}) {
  let n = 0;
  let live = "xoxe-1-refresh-0";
  const calls: Call[] = [];
  const fetchImpl = (async (url: string | URL, init?: RequestInit) => {
    const form = Object.fromEntries(new URLSearchParams(String(init?.body ?? "")));
    const auth = (init?.headers as Record<string, string> | undefined)?.Authorization;
    calls.push({ url: String(url), ...(auth ? { auth } : {}), form });
    const method = String(url).split("/").pop()!;
    const json = (b: unknown) => new Response(JSON.stringify(b), { status: 200, headers: { "content-type": "application/json" } });
    if (opts.fail?.[method]) return json(opts.fail[method]);
    if (method === "tooling.tokens.rotate") {
      if (form.refresh_token !== live) return json({ ok: false, error: "invalid_refresh_token" });
      n++;
      live = `xoxe-1-refresh-${n}`;
      return json({ ok: true, token: `xoxe.xoxp-1-access-${n}`, refresh_token: live, ...(opts.noTeam ? {} : { team_id: "T00000001" }), user_id: "U00000001", iat: 1_000_000, exp: opts.exp?.(n) ?? 1_000_000 + 43_200 });
    }
    if (method === "apps.manifest.export") return json({ ok: true, manifest: opts.manifest ?? { display_information: { name: "demo" } } });
    if (method === "apps.manifest.validate" || method === "apps.manifest.update") return json({ ok: true, permissions_updated: false });
    return json({ ok: false, error: "unknown_method" });
  }) as typeof fetch;
  return { fetchImpl, calls, live: () => live, rotations: () => n };
}

let dir: string;
let path: string;
beforeEach(() => { dir = mkdtempSync(join(tmpdir(), "slack-appcfg-")); path = join(dir, "cfg", "app-config-tokens.json"); });
afterEach(() => { rmSync(dir, { recursive: true, force: true }); });

describe("app configuration token store", () => {
  test("set: rotates at once, keeps only the new pair, file is 0600", async () => {
    const s = fakeSlack();
    const e = await addRefreshToken("xoxe-1-refresh-0", { path, fetchImpl: s.fetchImpl });
    expect(e.teamId).toBe("T00000001");
    const raw = readFileSync(path, "utf8");
    expect(raw).toContain("xoxe-1-refresh-1");
    expect(raw).not.toContain("xoxe-1-refresh-0");
    if (process.platform !== "win32") expect(statSync(path).mode & 0o777).toBe(0o600);
    expect(loadStore(path).default).toBe("T00000001");
    // No temp or lock file is left behind.
    expect(readdirSync(dirname(path))).toEqual(["app-config-tokens.json"]);
  });

  test("set keeps the new pair even when Slack does not name the workspace", async () => {
    const s = fakeSlack({ noTeam: true });
    await expect(addRefreshToken("xoxe-1-refresh-0", { path, fetchImpl: s.fetchImpl })).rejects.toThrow(/did not name the workspace/);
    expect(loadStore(path).teams.unknown!.refreshToken).toBe("xoxe-1-refresh-1");
  });

  test("set refuses anything that is not a refresh token", async () => {
    const s = fakeSlack();
    await expect(addRefreshToken("xoxp-1-nope", { path, fetchImpl: s.fetchImpl })).rejects.toThrow(/refresh token/);
    expect(s.calls.length).toBe(0);
  });

  test("access token: reused while fresh, rotated near expiry, each rotation uses the newest refresh token", async () => {
    const s = fakeSlack();
    await addRefreshToken("xoxe-1-refresh-0", { path, fetchImpl: s.fetchImpl });
    let now = 1_000_000 + 60;
    const a = await configAccessToken({ path, fetchImpl: s.fetchImpl, now: () => now, env: {} });
    expect(a).toEqual({ token: "xoxe.xoxp-1-access-1", teamId: "T00000001", rotated: false });
    now = 1_000_000 + 43_200 - 120; // under 5 minutes left
    const b = await configAccessToken({ path, fetchImpl: s.fetchImpl, now: () => now, env: {} });
    expect(b).toEqual({ token: "xoxe.xoxp-1-access-2", teamId: "T00000001", rotated: true });
    expect(loadStore(path).teams.T00000001!.refreshToken).toBe(s.live());
    const c = await configAccessToken({ path, fetchImpl: s.fetchImpl, force: true, env: {} });
    expect(c.token).toBe("xoxe.xoxp-1-access-3");
    expect(s.calls.filter((x) => x.url.endsWith("tooling.tokens.rotate")).map((x) => x.form.refresh_token))
      .toEqual(["xoxe-1-refresh-0", "xoxe-1-refresh-1", "xoxe-1-refresh-2"]);
    // rotate carries no Authorization header: the refresh token is the credential.
    expect(s.calls.every((x) => !x.url.endsWith("tooling.tokens.rotate") || !x.auth)).toBe(true);
  });

  test("concurrent callers with an expired token rotate once", async () => {
    // The first pair (from set) is long expired at `later`; the next one is not.
    const s = fakeSlack({ exp: (n) => (n === 1 ? 1_043_200 : 3_000_000) });
    await addRefreshToken("xoxe-1-refresh-0", { path, fetchImpl: s.fetchImpl });
    const later = () => 2_000_000;
    const results = await Promise.all([1, 2, 3, 4].map(() => configAccessToken({ path, fetchImpl: s.fetchImpl, now: later, env: {} })));
    // set rotated once; the four callers together once more.
    expect(s.rotations()).toBe(2);
    expect(new Set(results.map((r) => r.token))).toEqual(new Set(["xoxe.xoxp-1-access-2"]));
  });

  test("a failed rotation leaves the stored pair as it was", async () => {
    const s = fakeSlack();
    await addRefreshToken("xoxe-1-refresh-0", { path, fetchImpl: s.fetchImpl });
    const before = readFileSync(path, "utf8");
    const bad = fakeSlack({ fail: { "tooling.tokens.rotate": { ok: false, error: "invalid_refresh_token" } } });
    await expect(configAccessToken({ path, fetchImpl: bad.fetchImpl, force: true, env: {} })).rejects.toThrow(/invalid_refresh_token/);
    expect(readFileSync(path, "utf8")).toBe(before);
  });

  test("$SLACK_APP_CONFIG_TOKEN is used as given, no store needed", async () => {
    const s = fakeSlack();
    const r = await configAccessToken({ path, fetchImpl: s.fetchImpl, env: { SLACK_APP_CONFIG_TOKEN: "xoxe.xoxp-1-from-env" } });
    expect(r).toEqual({ token: "xoxe.xoxp-1-from-env", rotated: false });
    expect(s.calls.length).toBe(0);
  });

  test("several workspaces need --team unless one is default; no store says how to add one", async () => {
    await expect(configAccessToken({ path, env: {} })).rejects.toThrow(/slack app token set/);
    saveStore({ teams: { T00000001: { teamId: "T00000001", refreshToken: "xoxe-1-a" }, T00000002: { teamId: "T00000002", refreshToken: "xoxe-1-b" } } }, path);
    await expect(configAccessToken({ path, env: {} })).rejects.toThrow(/--team/);
    saveStore({ ...loadStore(path), default: "T00000001" }, path);
    expect(removeTeam("T00000001", path)).toBe(true);
    // Removing the default passes it to a remaining workspace.
    expect(loadStore(path).default).toBe("T00000002");
  });

  test("status shows no secrets", () => {
    const lines = describeStore({ default: "T00000001", teams: { T00000001: { teamId: "T00000001", userId: "U00000001", refreshToken: "xoxe-1-secret", accessToken: "xoxe.xoxp-1-secret", expiresAt: 1_000_000 + 3_700, rotatedAt: 1_000_000 } } }, 1_000_000);
    expect(lines).toEqual(["T00000001 (default) by U00000001: access token valid 1h01m, rotated 1970-01-12T13:46:40.000Z"]);
    expect(lines.join("\n")).not.toContain("secret");
  });
});

describe("apps.manifest calls", () => {
  test("export / validate / update send the app id, the manifest as JSON, and the bearer token", async () => {
    const s = fakeSlack({ manifest: { display_information: { name: "demo" } } });
    expect(await manifestExport("xoxe.xoxp-1-t", "A00000001", s.fetchImpl)).toEqual({ display_information: { name: "demo" } });
    await manifestValidate("xoxe.xoxp-1-t", { a: 1 }, "A00000001", s.fetchImpl);
    expect(await manifestUpdate("xoxe.xoxp-1-t", "A00000001", { a: 1 }, s.fetchImpl)).toEqual({ permissionsUpdated: false });
    expect(s.calls.map((c) => [c.url.split("/").pop(), c.auth, c.form])).toEqual([
      ["apps.manifest.export", "Bearer xoxe.xoxp-1-t", { app_id: "A00000001" }],
      ["apps.manifest.validate", "Bearer xoxe.xoxp-1-t", { manifest: '{"a":1}', app_id: "A00000001" }],
      ["apps.manifest.update", "Bearer xoxe.xoxp-1-t", { app_id: "A00000001", manifest: '{"a":1}' }],
    ]);
  });

  test("validation errors list Slack's pointers", async () => {
    const s = fakeSlack({ fail: { "apps.manifest.validate": { ok: false, error: "invalid_manifest", errors: [{ message: "must be a string", pointer: "/display_information/name" }] } } });
    await expect(manifestValidate("xoxe.xoxp-1-t", { a: 1 }, undefined, s.fetchImpl))
      .rejects.toThrow("Slack error on apps.manifest.validate: invalid_manifest\n  /display_information/name must be a string");
  });

  test("parseManifest wants a JSON object", () => {
    expect(parseManifest('{"a":1}')).toEqual({ a: 1 });
    expect(() => parseManifest("[1]")).toThrow(/JSON object/);
    expect(() => parseManifest("a: 1")).toThrow(/JSON object/);
  });
});

// --- CLI ---------------------------------------------------------------------

const TS_ENTRY = join(dirname(fileURLToPath(import.meta.url)), "..", "ts", "cli.ts");

function run(args: string[], env: Record<string, string>, stdin?: string): Promise<{ exitCode: number; stdout: string; stderr: string }> {
  const {
    SLACK_MCP_XOXP_TOKEN: _t, SLACK_TOKEN: _s, SLACK_BOT_TOKEN: _b, HOME: _h, SLACK_COOKIE: _c, SLACK_MCP_XOXD_COOKIE: _d,
    SLACK_WORKSPACE: _w, SLACK_APP_CONFIG_TOKEN: _a, SLACK_APP_CONFIG_REFRESH_TOKEN: _r, SLACK_APP_CONFIG_FILE: _f, ...rest
  } = process.env as Record<string, string>;
  return new Promise((resolve, reject) => {
    const child = spawn("bun", ["run", TS_ENTRY, ...args], { cwd: env.HOME, env: { ...rest, ...env } });
    let stdout = "";
    let stderr = "";
    child.stdout.on("data", (d: Buffer) => { stdout += String(d); });
    child.stderr.on("data", (d: Buffer) => { stderr += String(d); });
    child.on("close", (code: number | null) => resolve({ exitCode: code ?? -1, stdout, stderr }));
    child.on("error", reject);
    child.stdin.end(stdin ?? "");
  });
}

describe("slack app (CLI)", { timeout: 60_000 }, () => {
  let server: Server;
  let base: string;
  let live = "xoxe-1-refresh-0";
  let n = 0;
  beforeEach(async () => {
    live = "xoxe-1-refresh-0"; n = 0;
    server = createServer((req, res) => {
      let body = "";
      req.on("data", (d) => { body += String(d); });
      req.on("end", () => {
        const form = Object.fromEntries(new URLSearchParams(body));
        const method = (req.url ?? "").split("/").pop();
        let out: unknown = { ok: false, error: "unknown_method" };
        if (method === "tooling.tokens.rotate") {
          out = form.refresh_token === live
            ? (n++, live = `xoxe-1-refresh-${n}`, { ok: true, token: `xoxe.xoxp-1-access-${n}`, refresh_token: live, team_id: "T00000001", user_id: "U00000001", iat: Math.floor(Date.now() / 1000), exp: Math.floor(Date.now() / 1000) + 43_200 })
            : { ok: false, error: "invalid_refresh_token" };
        } else if (method === "apps.manifest.export") {
          out = req.headers.authorization === `Bearer xoxe.xoxp-1-access-${n}` ? { ok: true, manifest: { display_information: { name: "demo" } } } : { ok: false, error: "invalid_auth" };
        }
        res.setHeader("content-type", "application/json");
        res.end(JSON.stringify(out));
      });
    });
    await new Promise<void>((r) => server.listen(0, "127.0.0.1", () => r()));
    base = `http://127.0.0.1:${(server.address() as { port: number }).port}/api`;
  });
  afterEach(async () => { await new Promise((r) => server.close(r)); });

  test("token set from stdin, status, manifest export — no Slack login, no secret in output", async () => {
    const env = { HOME: dir, SLACK_API_BASE: base };
    const set = await run(["app", "token", "set"], env, "xoxe-1-refresh-0\n");
    expect(set.stderr).toBe("");
    expect(set.exitCode).toBe(0);
    expect(set.stdout).toMatch(/^Stored the app configuration token for team T00000001; access token valid until /);
    const status = await run(["app", "token", "status"], env);
    expect(status.stdout).toMatch(/^T00000001 \(default\) by U00000001: access token valid 1[12]h\d\dm/);
    const exp = await run(["app", "manifest", "export", "A00000001"], env);
    expect(exp.exitCode).toBe(0);
    expect(JSON.parse(exp.stdout)).toEqual({ display_information: { name: "demo" } });
    const all = [set, status, exp].map((r) => r.stdout + r.stderr).join("\n");
    expect(all).not.toMatch(/xoxe/);
    const stored = readFileSync(join(dir, ".config", "slack-cli", "app-config-tokens.json"), "utf8");
    expect(stored).toContain(live);
  });

  test("token set with no input refuses and points at stdin / the env var", async () => {
    const r = await run(["app", "token", "set"], { HOME: dir, SLACK_API_BASE: base }, "");
    expect(r.exitCode).not.toBe(0);
    expect(r.stderr).toMatch(/refresh token/);
  });
});
