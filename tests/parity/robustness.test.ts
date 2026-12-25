// What happens when something around the CLI is not as it should be: a full
// non-blocking pipe, a package upgraded or removed under a running command, a
// connection that says nothing, no certificate store, a proxy that cannot be
// used, a broken profiles.json, gateways that answer for Slack.
import { describe, expect, test } from "../harness.ts";
import { spawn, spawnSync } from "node:child_process";
import { chmodSync, copyFileSync, existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, realpathSync, renameSync, rmSync } from "node:fs";
import { createServer, type Server, type Socket } from "node:net";
import { createServer as createTlsServer } from "node:https";
import type { AddressInfo } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { startMock } from "../mock.ts";
import { AUTH, ENABLED, EXE, HAVE_PTY, ONE, PROFILES_FILE, ROOT, RS_IMPL, SELF, TS_IMPL, USERS, WIN, all, exits, has, native, page, parity, run, same, type Case, type Outcome } from "./runner.ts";

const noRequests = (o: Outcome) => expect(o.requests).toEqual([]);

// ─────────────────────────── a full, non-blocking pipe ───────────────────────────

/** Runs a command with stdout and stderr on non-blocking pipes, read slowly. */
const SLOW_READER = [
  "import os, sys, threading, time",
  "pipes = [os.pipe() for _ in range(2)]",
  "for _, w in pipes:",
  "    os.set_blocking(w, False)",
  "pid = os.fork()",
  "if pid == 0:",
  "    for n, (_, w) in enumerate(pipes):",
  "        os.dup2(w, n + 1)",
  "    os.execvp(sys.argv[1], sys.argv[1:])",
  "for _, w in pipes:",
  "    os.close(w)",
  "got = [bytearray(), bytearray()]",
  "def read(n):",
  "    time.sleep(0.5)",
  "    while b := os.read(pipes[n][0], 8192):",
  "        got[n] += b",
  "        time.sleep(0.002)",
  "threads = [threading.Thread(target=read, args=(n,)) for n in range(2)]",
  "for t in threads: t.start()",
  "for t in threads: t.join()",
  "_, status = os.waitpid(pid, 0)",
  "sys.stdout.buffer.write(bytes(got[0]))",
  "sys.stderr.buffer.write(bytes(got[1]))",
  "sys.stdout.flush(); sys.stderr.flush()",
  "sys.exit(os.waitstatus_to_exitcode(status) % 256)",
].join("\n");

const MANY = { ...USERS, ...AUTH, "search.messages": page(Array.from({ length: 100 }, (_, i) => ({ type: "message", user: "U00000001", ts: `1700000${String(i).padStart(3, "0")}.000001`, text: `${i} ${"x".repeat(3000)}`, channel: { id: "C00000001", name: "general" } }))) };

describe.skipIf(!ENABLED || !HAVE_PTY)("a reader slower than the writer, on non-blocking pipes", () => {
  test("every byte arrives, and the exit code is the command's", { timeout: 60_000 }, async () => {
    const c = { args: ["search", "q", "--count", "100"], fixtures: MANY };
    const slowly = (impl: typeof RS_IMPL) => run({ cmd: "python3", args: ["-I", "-B", "-c", SLOW_READER, impl.cmd, ...impl.args] }, c);
    const [ts, rs] = [await slowly(TS_IMPL), await slowly(RS_IMPL)];
    expect(ts.stdout.length).toBeGreaterThan(300_000);
    same(rs, ts);
  });
});

// ─────────────────────────── the program file replaced or gone ───────────────────────────

/** `send … --async` from a copy of the binary, `then` done to that copy while
 *  the command still waits for its message on stdin. */
async function queueWhile(then: (exe: string) => void): Promise<{ exit: number | null; stderr: string; job: Record<string, unknown>; posted: number; lastFailed: boolean }> {
  const base = realpathSync(mkdtempSync(join(tmpdir(), "slack-parity-")));
  const home = join(base, "home");
  mkdirSync(join(home, "work"), { recursive: true });
  const exe = join(base, `slack${EXE}`);
  copyFileSync(RS_IMPL.cmd, exe);
  chmodSync(exe, 0o755);
  const mock = await startMock({ inline: { ...USERS, ...AUTH }, writeDefaults: true });
  try {
    const env = { PATH: process.env.PATH ?? "", HOME: home, TZ: "Asia/Tokyo", SLACK_API_BASE: `${mock.baseUrl}/api`, SLACK_TOKEN: "xoxp-fake", SLACK_QUIET_TZ: "Invalid/Zone", SLACK_HUB_ATTRIBUTION: "off", SLACK_HUB_PACKAGE_ROOT: ROOT };
    const child = spawn(exe, ["search", "-", "--async"], { cwd: join(home, "work"), env, stdio: ["pipe", "ignore", "pipe"] });
    let stderr = "";
    child.stderr.on("data", (d: Buffer) => { stderr += d.toString(); });
    const ended = new Promise<number | null>((r) => child.on("close", (code) => r(code)));
    await new Promise((r) => setTimeout(r, 1500));
    then(exe);
    child.stdin.end("hello");
    const exit = await ended;
    const jobs = join(home, ".local/state/slack-post/jobs");
    let job: Record<string, unknown> = {};
    for (const until = Date.now() + 20_000; Date.now() < until; await new Promise((r) => setTimeout(r, 50))) {
      const file = existsSync(jobs) ? readdirSync(jobs).find((f) => f.endsWith(".json")) : undefined;
      try { if (file) job = JSON.parse(readFileSync(join(jobs, file), "utf8")); } catch { continue; }
      if (job.status !== "queued" && job.status !== "running") break;
    }
    return { exit, stderr, job, posted: mock.requests.filter((r) => r.method.startsWith("search")).length, lastFailed: readdirSync(join(home, ".local/state/slack-post")).some((f) => f.includes("failed")) };
  } finally {
    await mock.stop();
    rmSync(base, { recursive: true, force: true, maxRetries: 10 });
  }
}

// Windows does not let a running program's file be replaced or removed.
describe.skipIf(!ENABLED || SELF || WIN)("--async while the package changes under it", () => {
  test("upgraded: the worker is the program now in its place", { timeout: 60_000 }, async () => {
    const r = await queueWhile((exe) => { copyFileSync(RS_IMPL.cmd, `${exe}.new`); chmodSync(`${exe}.new`, 0o755); renameSync(`${exe}.new`, exe); });
    expect(r.exit).toBe(0);
    expect(r.job.status).not.toBe("queued");
    expect(r.posted).toBeGreaterThan(0);
  });

  test("removed: it is said, the job is failed, the exit code is not 0", { timeout: 60_000 }, async () => {
    const r = await queueWhile((exe) => rmSync(exe));
    expect(r.exit).toBe(1);
    expect(r.stderr).toContain("Error: not queued, nothing was sent");
    expect(r.job.status).toBe("failed");
    expect(r.lastFailed).toBe(true);
    expect(r.posted).toBe(0);
  });
});

// ─────────────────────────── a connection that says nothing ───────────────────────────

/** Answers what `answers` names, and nothing at all to anything else. */
async function silentServer(answers: Record<string, unknown>): Promise<{ url: string; seen: string[]; stop: () => void }> {
  const seen: string[] = [];
  const open = new Set<Socket>();
  const server: Server = createServer((s) => {
    open.add(s);
    s.on("close", () => open.delete(s));
    s.on("error", () => {});
    s.on("data", (d) => {
      const method = /^\S+ \/+api\/+([\w.]+)/.exec(d.toString())?.[1];
      if (!method) return;
      seen.push(method);
      if (!(method in answers)) return;
      const body = JSON.stringify(answers[method]);
      s.write(`HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: ${Buffer.byteLength(body)}\r\n\r\n${body}`);
    });
  });
  await new Promise<void>((r) => server.listen(0, "127.0.0.1", r));
  return { url: `http://127.0.0.1:${(server.address() as AddressInfo).port}/api`, seen, stop: () => { for (const s of open) s.destroy(); server.close(); } };
}

describe.skipIf(!ENABLED || SELF || WIN)("a stream that waits on a silent server", () => {
  for (const signal of ["SIGINT", "SIGTERM"] as const) {
    test(`${signal} ends it, exit 0`, { timeout: 60_000 }, async () => {
      const server = await silentServer({
        "auth.test": AUTH["auth.test"],
        "users.conversations": { ok: true, channels: [{ id: "C00000001", name: "general", is_member: true }] },
      });
      const home = realpathSync(mkdtempSync(join(tmpdir(), "slack-parity-")));
      try {
        const child = spawn(RS_IMPL.cmd, ["stream", "--no-relay", "--as-user", "--grep", "x"], { cwd: home, env: { PATH: process.env.PATH ?? "", HOME: home, SLACK_API_BASE: server.url, SLACK_TOKEN: "xoxp-fake", SLACK_HUB_PACKAGE_ROOT: ROOT }, stdio: ["ignore", "ignore", "pipe"] });
        let stderr = "";
        child.stderr.on("data", (d: Buffer) => { stderr += d.toString(); });
        const ended = new Promise<number | null>((r) => child.on("close", (code) => r(code)));
        for (const until = Date.now() + 30_000; !server.seen.includes("conversations.history") && Date.now() < until;) await new Promise((r) => setTimeout(r, 25));
        expect(server.seen).toContain("conversations.history");
        const at = Date.now();
        child.kill(signal);
        const timer = setTimeout(() => child.kill("SIGKILL"), 15_000);
        expect(await ended).toBe(0);
        clearTimeout(timer);
        expect(Date.now() - at).toBeLessThan(15_000);
        expect(stderr).not.toContain("reconnecting");
      } finally {
        server.stop();
        rmSync(home, { recursive: true, force: true });
      }
    });
  }
});

// ─────────────────────────── certificates and proxies ───────────────────────────

const NO_STORE = { SSL_CERT_FILE: "/nonexistent/ca.pem", SSL_CERT_DIR: "/nonexistent/certs" };

parity("parity: a system without a certificate store", [
  { name: "an http:// base needs none", args: ["search", "q"], env: NO_STORE, fixtures: ONE(), check: exits(0) },
]);

const BAD_PROXY = (value: string, url: string): Case & { expect: (o: Outcome) => void } => ({
  name: `HTTP_PROXY=${value}`, args: ["search", "q"], env: { HTTP_PROXY: value }, fixtures: ONE(),
  expect: all(exits(1), noRequests, has("stderr", url), (o) => expect(o.stderr).not.toContain(value)),
});
// The TypeScript says "no answer" of these: bun's fetch throws.
native("a proxy that cannot be used is never passed over", [
  BAD_PROXY("http://u:p#w@127.0.0.1:9", "the proxy in HTTP_PROXY is not an http:// or https:// URL that can be read, and nothing was sent"),
  BAD_PROXY("socks5://127.0.0.1:9", "the proxy in HTTP_PROXY is not"),
  { name: "the relay's /health too", args: ["relay", "health", "--url", "{mock}", "--token", "t"], env: { http_proxy: "not a url" }, fixtures: { health: { ok: true } }, expect: all(exits(1), noRequests, has("stderr", `the proxy in ${WIN ? "HTTP_PROXY" : "http_proxy"} is not`)) },
]);

parity("parity: the relay goes through the user's proxy", [
  // The mock is the proxy; the relay's own name leads nowhere.
  { name: "relay health", args: ["relay", "health", "--url", "http://relay.invalid", "--token", "t"], env: { HTTP_PROXY: "{mock}" }, fixtures: { health: { ok: true } }, check: all(exits(0), (o) => expect(o.requests.map((r) => r.method)).toEqual(["health"])) },
]);

const OPENSSL = !WIN && spawnSync("openssl", ["version"]).status === 0;
describe.skipIf(!ENABLED || !OPENSSL)("the relay's certificate", () => {
  test("NODE_EXTRA_CA_CERTS and NODE_TLS_REJECT_UNAUTHORIZED=0 count, as for the API", { timeout: 90_000 }, async () => {
    const dir = realpathSync(mkdtempSync(join(tmpdir(), "slack-parity-tls-")));
    const [key, cert] = [join(dir, "key.pem"), join(dir, "cert.pem")];
    const made = spawnSync("openssl", ["req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1", "-nodes", "-keyout", key, "-out", cert, "-days", "2", "-subj", "/CN=localhost", "-addext", "subjectAltName=DNS:localhost", "-addext", "basicConstraints=critical,CA:FALSE", "-addext", "extendedKeyUsage=serverAuth"], { encoding: "utf8" });
    expect(made.status, made.stderr).toBe(0);
    const server = createTlsServer({ key: readFileSync(key), cert: readFileSync(cert) }, (_req, res) => { res.setHeader("content-type", "application/json"); res.end('{"ok":true}'); });
    await new Promise<void>((r) => server.listen(0, "127.0.0.1", r));
    const args = ["relay", "health", "--url", `https://localhost:${(server.address() as AddressInfo).port}`, "--token", "t"];
    try {
      for (const [who, impl] of Object.entries({ ts: TS_IMPL, rs: RS_IMPL })) {
        for (const [env, exit] of [[{}, 1], [{ NODE_EXTRA_CA_CERTS: cert }, 0], [{ NODE_TLS_REJECT_UNAUTHORIZED: "0" }, 0]] as const) {
          const o = await run(impl, { args, env });
          const failed = o.stderr.split("\n").find((l) => l.includes("cannot reach"));
          expect({ who, env, exit: o.exit, failed: exit ? undefined : failed }).toEqual({ who, env, exit, failed: undefined });
        }
      }
    } finally {
      server.close();
      rmSync(dir, { recursive: true, force: true });
    }
  });
});

// ─────────────────────────── a broken profiles.json ───────────────────────────

const STORE = ".config/slack-cli/profiles.json";
const BROKEN: Record<string, string> = {
  "cut off": '{"profiles": {"a": {"token": "xoxp-a"', empty: "", null: "null", "a list": "[]", "with a BOM": '\uFEFF{"profiles":{}}', "without profiles": '{"users":{}}',
};
const FREE = [["--help"], ["send", "--help"], ["auth", "--help"], ["upgrade", "--help"], ["sent"], ["jobs"], ["relay", "health"], ["agent", "status", "C00000001:1700000000.000100", "active"]];

parity("parity: a profiles.json that cannot be read stops only what needs it", [
  ...FREE.map((args): Case => ({ name: `${args.join(" ")}: goes on`, args, files: { [STORE]: BROKEN["cut off"]! }, check: (o) => expect(o.stderr).not.toContain("profiles.json") })),
  ...Object.entries(BROKEN).flatMap(([what, text]): Case[] => [
    { name: `${what}: a command that needs a token names the file`, args: ["search", "q"], env: { SLACK_TOKEN: null }, files: { [STORE]: text }, check: all(exits(1), has("stderr", "<tmp>/home/.config/slack-cli/profiles.json"), noRequests) },
    { name: `${what}: auth ls names it`, args: ["auth", "ls"], files: { [STORE]: text }, check: all(exits(1), has("stderr", "profiles.json")) },
  ]),
  { name: "a lone surrogate in it is no error", args: ["search", "q"], env: { SLACK_TOKEN: null }, files: { [STORE]: '{"profiles":{"a":{"token":"xoxp-a","team":"\\ud800","teamId":"T00000001","url":"https://acme.slack.com/","user":"a"}}}', ".slack-cli/workspace": "a" }, fixtures: ONE(), check: exits(0) },
]);

// ─────────────────────────── auth: options that say nothing ───────────────────────────

const WITH_COOKIE = { [STORE]: JSON.stringify({ profiles: { a: { token: "xoxc-a", team: "A", teamId: "T00000001", url: "https://acme.slack.com/", user: "a", cookie: "xoxd-a" } } }) };
parity("parity: auth with an empty -w, or --no-token", [
  { name: "auth save -w \"\" saves the current workspace", args: ["auth", "save", "--envfile", "e", "-w", ""], files: WITH_COOKIE, check: exits(0) },
  { name: "auth tokens -w \"\" has the bot token too", args: ["auth", "tokens", "-w", ""], env: { SLACK_BOT_TOKEN: "xoxb-b" }, files: PROFILES_FILE, check: has("stdout", "SLACK_BOT_TOKEN") },
  { name: "auth token --no-token reads stdin", args: ["auth", "token", "--no-token"], stdin: "", check: all(exits(1), has("stderr", "No token provided on stdin."), noRequests) },
]);

// ─────────────────────────── a wrapped command's environment ───────────────────────────

const RUN = ["agent", "run", "C00000001:1700000000.000100", "--"];
const SESSION = { "agents.sessions.setStatus": { ok: true } };
const NO_SH = { win32: "a POSIX shell in the case" };
parity("parity: agent run starts its command with the CLI's environment", [
  {
    name: "variables of the .env files", args: [...RUN, "sh", "-c", "echo \"$FROM_GLOBAL $FROM_CWD $FROM_SHELL [$SLACK_API_BASE]\""], fixtures: SESSION, skip: NO_SH,
    env: { SLACK_BOT_TOKEN: "xoxb-fake", FROM_SHELL: "c", SLACK_API_BASE: null }, files: { ".config/slack-cli/.env": "SLACK_API_BASE={mock}/api\nFROM_GLOBAL=a\n", "work/.env": "FROM_CWD=b\n" }, check: all(exits(0), has("stdout", "a b c [<mock>/api]\n")),
  },
  {
    name: "an identity's token", args: ["@bot", ...RUN, "sh", "-c", "echo \"$SLACK_BOT_TOKEN $SLACK_HUB_IDENTITY\""], fixtures: SESSION, skip: NO_SH,
    files: { ".config/slack-hub/settings.yml": "identities:\n  bot: {kind: bot, env_file: ~/bot.env}\n", "bot.env": "SLACK_BOT_TOKEN=xoxb-identity\n" }, check: all(exits(0), has("stdout", "xoxb-identity bot\n")),
  },
  // macOS' own posix_spawnp gives such a file to sh, so the binary runs it there.
  { name: "a file that is no program", args: [...RUN, "./x.sh"], env: { SLACK_BOT_TOKEN: "xoxb-fake" }, fixtures: SESSION, skip: { ...NO_SH, darwin: "its posix_spawnp runs the file with sh" }, files: { "work/x.sh": "echo hi\n" }, modes: { "work/x.sh": 0o755 }, check: exits(1) },
]);
