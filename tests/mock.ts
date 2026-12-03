// Mock Slack API server. Serves anonymized fixtures from tests/fixtures/mock/.
//
// Usage:
//   import { startMock, stopMock } from "./mock.ts";
//   const { baseUrl } = await startMock();
//   // ... run CLI with SLACK_API_BASE=baseUrl ...
//   await stopMock();

import { isUtf8 } from "node:buffer";
import { readdir, readFile } from "node:fs/promises";
import { join, dirname } from "node:path";
import { fileURLToPath } from "node:url";
import { createServer, type Server, type IncomingMessage, type ServerResponse } from "node:http";

const HERE = dirname(fileURLToPath(import.meta.url));
const MOCK = join(HERE, "fixtures", "mock");

type Fixtures = Map<string, unknown>;

function fixtureKey(method: string, params: Record<string, string>): string {
  const parts = Object.keys(params)
    .sort()
    .map((k) => `${k}=${params[k]}`)
    .join("&");
  return parts ? `${method}__${parts}` : method;
}

function safeName(key: string): string {
  return key.replace(/[^a-zA-Z0-9_.=&-]/g, "_");
}

/** A fixture value shaped `{ __byAuth: { "Bearer xoxb-...": {...}, "*": {...} } }`
 *  branches its response on the request's Authorization header — lets a test
 *  simulate two tokens hitting the identical method+params (e.g. a bot token
 *  rejected, a user token accepted) without the mock otherwise inspecting
 *  headers. Fixtures without `__byAuth` pass through unchanged. */
function resolveByAuth(fx: unknown, req: IncomingMessage): unknown {
  if (fx && typeof fx === "object" && !Array.isArray(fx) && "__byAuth" in (fx as Record<string, unknown>)) {
    const byAuth = (fx as Record<string, unknown>).__byAuth as Record<string, unknown>;
    const auth = req.headers.authorization ?? "";
    return byAuth[auth] ?? byAuth["*"] ?? { ok: false, error: `no_fixture_for_auth:${auth}` };
  }
  return fx;
}

async function loadFixtures(): Promise<Fixtures> {
  const map: Fixtures = new Map();
  const files = await readdir(MOCK).catch(() => [] as string[]);
  for (const f of files) {
    if (!f.endsWith(".json")) continue;
    const data = JSON.parse(await readFile(join(MOCK, f), "utf8"));
    map.set(f.replace(/\.json$/, ""), data);
  }
  return map;
}

export type RecordedRequest = {
  method: string;
  httpMethod: string;
  params: Record<string, string>;
  /** The body as text; one that is not UTF-8 (an uploaded image) as
   *  `base64:` and its bytes in base64, so that every byte counts. */
  body: string;
  /** Incoming request headers (lowercased keys, per Node's http module) — lets
   *  tests assert on Authorization/Cookie forwarding. */
  headers: Record<string, string | string[] | undefined>;
  /** When it arrived and when it was answered (performance.now()): two
   *  requests in flight at once were sent side by side, in an order the
   *  network decides. */
  at?: number;
  done?: number;
};

export type MockHandle = {
  baseUrl: string;
  /** Every request the mock served, in order — lets tests assert on POST bodies. */
  requests: RecordedRequest[];
  stop: () => Promise<void>;
};

export type InlineFixtures = Record<string, unknown>;

export async function startMock(
  opts: {
    port?: number; inline?: InlineFixtures;
    /** A successful chat.update is remembered and later reads of that message
     *  return the new text — for read-back checks (pinlog set). Off by
     *  default: tests that re-read a fixture expect it unchanged. */
    rememberEdits?: boolean;
    /** reactions.add/remove, pins.add and conversations.rename answer as
     *  Slack does when no fixture names them. The parity suite turns this
     *  on; the unit tests leave it off, since some of them count on those
     *  methods failing for want of a fixture. */
    writeDefaults?: boolean;
    /** Every answer waits this long (ms), so that requests a client sends
     *  side by side are seen in flight together (RecordedRequest at/done),
     *  whichever of them arrives first. */
    answerDelayMs?: number;
  } = {},
): Promise<MockHandle> {
  const { port = 0, inline, rememberEdits = false, writeDefaults = false, answerDelayMs = 0 } = opts;
  const fixtures: Fixtures = inline
    ? new Map(Object.entries(inline))
    : await loadFixtures();

  const requests: RecordedRequest[] = [];
  // Set once the server listens, before any request can arrive.
  let baseUrl = "";
  const sequenceCalls = new Map<string, number>();
  // What a successful chat.update stored, so a later read of that message
  // returns the edited text — as Slack does, and as a read-back check needs.
  const edited = new Map<string, string>();
  const bodyFields = (body: string): Record<string, unknown> => {
    try { return JSON.parse(body) as Record<string, unknown>; } catch { return Object.fromEntries(new URLSearchParams(body)); }
  };
  const withEdits = (body: unknown, channel: string | undefined): unknown => {
    if (!edited.size || !channel || !body || typeof body !== "object") return body;
    const b = body as { messages?: Record<string, unknown>[] };
    if (!Array.isArray(b.messages)) return body;
    return { ...b, messages: b.messages.map((m) => {
      const text = edited.get(`${channel}:${String(m.ts)}`);
      if (text === undefined) return m;
      const { blocks: _b, ...rest } = m;
      return { ...rest, text };
    }) };
  };

  // `{ __sequence: [...] }` on a GET fixture: the next response per call,
  // repeating the last — as the POST overrides do.
  const nextOf = (fx: unknown, method: string): unknown => {
    const seq = (fx as { __sequence?: unknown[] } | undefined)?.__sequence;
    if (!seq) return fx;
    const n = (sequenceCalls.get(method) ?? 0) + 1;
    sequenceCalls.set(method, n);
    return seq[Math.min(n, seq.length) - 1];
  };

  const server: Server = createServer((req: IncomingMessage, res: ServerResponse) => {
    const at = performance.now();
    let rec: RecordedRequest | undefined;
    const url = new URL(req.url ?? "/", "http://localhost");
    // A path outside /api/ (a file download, relay /health) is answered the
    // same way: `{mock}/files/F1/a.txt` by the fixture "files_F1_a.txt".
    const method = url.pathname.replace(/^\/+api\/+/, "").replace(/^\/+/, "");
    const params: Record<string, string> = {};
    for (const [k, v] of url.searchParams) params[k] = v;

    // `{mock}` in a fixture's answer (a download URL in files.info, a
    // permalink) is this mock's own URL, which is only known once it listens.
    const withBase = (text: string): string => text.replaceAll("{mock}", baseUrl);
    const respond = (body: unknown, status = 200): void => {
      if (answerDelayMs > 0) setTimeout(() => answer(body, status), answerDelayMs);
      else answer(body, status);
    };
    const answer = (body: unknown, status: number): void => {
      let s = status;
      let retryAfterHdr: string | null = null;
      let extraHeaders: Record<string, string> = {};
      let statusText: string | undefined;
      if (body && typeof body === "object" && !Array.isArray(body)) {
        const b = body as Record<string, unknown>;
        if (typeof b.__status === "number") s = b.__status;
        // `__statusText`: the reason phrase of the status line, when it is
        // not the standard one (what fetch gives as `statusText`).
        if (typeof b.__statusText === "string") statusText = b.__statusText;
        if (b.__retryAfter !== undefined) retryAfterHdr = String(b.__retryAfter);
        if (b.__headers && typeof b.__headers === "object") {
          extraHeaders = b.__headers as Record<string, string>;
        }
      }
      res.statusCode = s;
      if (statusText !== undefined) res.statusMessage = statusText;
      res.setHeader("Content-Type", "application/json");
      if (retryAfterHdr !== null) res.setHeader("retry-after", retryAfterHdr);
      for (const [hk, hv] of Object.entries(extraHeaders)) res.setHeader(hk, withBase(String(hv)));
      // `{ __raw: "<text>" }` sends that text as the body, byte for byte: JSON
      // a JS object literal cannot spell (`1.0`, integers past 2^53, keys out
      // of JS order), or a body that is not JSON at all. `{ __rawBase64:
      // "<base64>" }` sends those bytes, as they are (a downloaded file).
      const b = body && typeof body === "object" && !Array.isArray(body) ? (body as Record<string, unknown>) : {};
      if (rec) rec.done = performance.now();
      if (typeof b.__rawBase64 === "string") {
        res.end(Buffer.from(b.__rawBase64, "base64"));
        return;
      }
      res.end(withBase(typeof b.__raw === "string" ? b.__raw : JSON.stringify(body)));
    };

    if (req.method === "POST") {
      const chunks: Buffer[] = [];
      req.on("data", (chunk: Buffer) => chunks.push(chunk));
      req.on("end", () => {
        // Decoded once whole: a character split across two chunks stays one.
        const bytes = Buffer.concat(chunks);
        const body = isUtf8(bytes) ? bytes.toString("utf8") : `base64:${bytes.toString("base64")}`;
        requests.push(rec = { method, httpMethod: "POST", params, body, headers: req.headers, at });
        // An inline fixture keyed by the bare method name (e.g. "chat.postMessage":
        // {ok:false,...}) overrides the hardcoded success default below — lets
        // tests simulate a failure on an otherwise-faked write endpoint.
        const override = fixtures.get(safeName(method));
        // `{ __whenBodyIncludes: { needle, response } }` answers `response` only
        // when the POST body contains `needle`, and falls through to the default
        // otherwise — lets a test refuse one FIELD of a write (e.g. `metadata`)
        // and check the caller retries without it.
        const cond = (override as { __whenBodyIncludes?: { needle: string; response: unknown } } | undefined)?.__whenBodyIncludes;
        // `{ __sequence: [r1, r2, …] }` answers each call with the next response
        // (repeating the last) — lets a test walk a paged read page by page.
        const seq = (override as { __sequence?: unknown[] } | undefined)?.__sequence;
        if (seq) {
          const n = (sequenceCalls.get(method) ?? 0) + 1;
          sequenceCalls.set(method, n);
          respond(seq[Math.min(n, seq.length) - 1]);
          return;
        }
        if (cond) {
          if (body.includes(cond.needle)) {
            respond(cond.response);
            return;
          }
        } else if (override) {
          respond(resolveByAuth(override, req));
          return;
        }
        // Best-effort lookup: ignore body for fixture lookup. POST endpoints
        // we fake: chat.postMessage, conversations.open.
        if (method === "chat.postMessage") {
          respond({ ok: true, ts: "1700000000.000100", channel: "C00000001" });
          return;
        }
        if (method === "chat.update") {
          const f = bodyFields(body);
          if (rememberEdits && typeof f.channel === "string" && typeof f.ts === "string" && typeof f.text === "string") edited.set(`${f.channel}:${f.ts}`, f.text);
          respond({ ok: true, ts: "1700000000.000100", channel: "C00000001" });
          return;
        }
        if (method === "chat.delete") {
          respond({ ok: true, ts: "1700000000.000100", channel: "C00000001" });
          return;
        }
        if (method === "chat.scheduleMessage") {
          respond({ ok: true, scheduled_message_id: "Q00000001", channel: "C00000001", post_at: 1700100000 });
          return;
        }
        if (method === "chat.deleteScheduledMessage") {
          respond({ ok: true });
          return;
        }
        // ask/poll seed their pills, and collect/void/close swap them.
        if (writeDefaults && (method === "reactions.add" || method === "reactions.remove")) {
          respond({ ok: true });
          return;
        }
        // pinlog new pins the board it posts (and `pinlog pin` re-pins one).
        if (writeDefaults && method === "pins.add") {
          respond({ ok: true });
          return;
        }
        if (method === "conversations.open") {
          respond({ ok: true, channel: { id: "C00000099" } });
          return;
        }
        if (method === "conversations.create") {
          respond({ ok: true, channel: { id: "C00000042", name: "new-channel" } });
          return;
        }
        if (method === "conversations.invite") {
          respond({ ok: true, channel: { id: "C00000042" } });
          return;
        }
        // The channel under its new name, as Slack answers.
        if (writeDefaults && method === "conversations.rename") {
          const f = bodyFields(body);
          respond({ ok: true, channel: { id: f.channel, name: f.name } });
          return;
        }
        if (method === "upload-slot") {
          res.statusCode = 200;
          res.end("uploaded");
          return;
        }
        if (method === "files.completeUploadExternal") {
          respond({ ok: true, files: [{ id: "F00000001", permalink: "https://acme.slack.com/files/U00000001/F00000001/test.txt" }] });
          return;
        }
        const key = safeName(fixtureKey(method, {}));
        const fx = fixtures.get(key);
        if (fx) respond(resolveByAuth(fx, req));
        else respond({ ok: false, error: `no_fixture:${key}` }, 200);
      });
      return;
    }

    requests.push(rec = { method, httpMethod: "GET", params, body: "", headers: req.headers, at });

    // Special GET handlers that need dynamic content (a fixture of its own
    // replaces it: `upload_url: "{mock}/api/…"`, or a failure)
    if (method === "files.getUploadURLExternal" && !fixtures.has(method) && !fixtures.has(safeName(fixtureKey(method, params)))) {
      respond({ ok: true, upload_url: `http://${req.headers.host}/api/upload-slot`, file_id: "F00000001" });
      return;
    }

    const key = safeName(fixtureKey(method, params));
    const fx = fixtures.get(key);
    if (fx) {
      respond(withEdits(resolveByAuth(nextOf(fx, method), req), params.channel));
      return;
    }
    // Fall back: ignore params (so minor param drift still returns something).
    const looseKey = safeName(method);
    const loose = fixtures.get(looseKey);
    if (loose) {
      respond(withEdits(resolveByAuth(nextOf(loose, method), req), params.channel));
      return;
    }
    respond({ ok: false, error: `no_fixture:${key}` }, 200);
  });

  await new Promise<void>((resolve) => server.listen(port, "127.0.0.1", resolve));
  const addr = server.address();
  if (!addr || typeof addr === "string") throw new Error("failed to start mock");
  baseUrl = `http://127.0.0.1:${addr.port}`;

  return {
    baseUrl,
    requests,
    stop: () =>
      new Promise<void>((resolve, reject) => {
        // A `server.close()` alone waits for every existing keep-alive
        // connection to finish. Tests abort poll loops while an HTTP request is
        // still in flight, so the client may never close its socket; the
        // teardown then hangs forever and the worker never moves on to the next
        // test file. Closing connections explicitly makes `stop()` finish even
        // when a keep-alive socket was left behind.
        //
        // The timer is the part that matters, and it is NOT belt-and-braces:
        // `closeAllConnections` is optional (hence `?.`), and where it is
        // missing — or does not reach a socket wedged mid-response — `close()`
        // never calls back and NOTHING reports it. Vitest has no timeout for
        // this: testTimeout and hookTimeout both sit above `afterAll`, so the
        // run simply stops with the last test still marked green. That is
        // exactly how this suite burned the whole CI budget after
        // `slack.test.ts`'s final test, with no failing test to point at.
        //
        // Resolving rather than rejecting is deliberate: the tests are over by
        // now, and a leaked listener in a worker that is about to exit is not
        // worth failing a build for. Being slow to reap a socket must not look
        // like a broken test suite.
        let settled = false;
        const done = (err?: Error | null) => {
          if (settled) return;
          settled = true;
          clearTimeout(timer);
          if (err) reject(err);
          else resolve();
        };
        const timer = setTimeout(() => done(), 2000);
        // Do not hold the process open for this timer alone.
        (timer as unknown as { unref?: () => void }).unref?.();
        server.close((err) => done(err));
        server.closeAllConnections?.();
      }),
  };
}
