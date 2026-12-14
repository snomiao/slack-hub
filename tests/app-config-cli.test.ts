// CLI: `slack app token …` / `slack app manifest …` against a local fake
// Slack: no Slack login needed, the refresh token goes in on stdin, and no
// token ever reaches the output.

import { describe, test, expect, beforeEach, afterEach } from "./harness.ts";
import { spawn } from "node:child_process";
import { createServer, type Server } from "node:http";
import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

let dir: string;
beforeEach(() => { dir = mkdtempSync(join(tmpdir(), "slack-appcfg-cli-")); });
afterEach(() => { rmSync(dir, { recursive: true, force: true }); });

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
