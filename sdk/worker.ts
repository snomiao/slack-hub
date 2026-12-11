import { doorbellOf, MAX_BODY_BYTES, plausiblySigned, readLimited, safeEqual, verifySlack, type Doorbell } from "../worker/src/slack.ts";
import { protocolAuthorized } from "../worker/src/hub.ts";
import { MemoryRelay } from "./memory.ts";

/** Supply shared, durable storage and runtime-specific upgrades through this port.
 * The backend receives authenticated stream/health requests and verified bells.
 * Its hello and /health should carry `version: VERSION` and
 * `protocol: RELAY_PROTOCOL`, so clients can tell which side to update. */
export interface RelayBackend {
  ring(bell: Doorbell): void | Promise<void>;
  fetch(request: Request): Response | Promise<Response>;
}

export type SlackHubWorkerOptions = {
  signingSecret: string;
  token: string;
  teamId?: string;
  backend?: RelayBackend;
  /** Limits for the default, single-process in-memory SSE backend. */
  retentionSec?: number;
  maxEvents?: number;
  maxClients?: number;
};

/** Standard Request -> Response relay handler. No Cloudflare or Node imports.
 * Without a backend, history lives in this instance's bounded memory. */
export default class SlackHubWorker {
  readonly #options: SlackHubWorkerOptions;
  #memory: MemoryRelay | undefined;

  constructor(options: SlackHubWorkerOptions) {
    if (!options.signingSecret || !options.token) throw new TypeError("signingSecret and token must not be empty");
    for (const key of ["retentionSec", "maxEvents", "maxClients"] as const) {
      const value = options[key];
      if (value !== undefined && (!Number.isSafeInteger(value) || value <= 0)) throw new TypeError(`${key} must be a positive integer`);
    }
    this.#options = { ...options };
  }

  #backend(): RelayBackend {
    return this.#options.backend ?? (this.#memory ??= new MemoryRelay(this.#options));
  }

  /** Bound so Bun.serve({fetch: worker.fetch}) and Hono.mount can use it directly. */
  readonly fetch = async (request: Request): Promise<Response> => {
    const url = new URL(request.url);
    if (url.pathname === "/slack/events" && request.method === "POST") {
      const timestamp = request.headers.get("x-slack-request-timestamp");
      const signature = request.headers.get("x-slack-signature");
      if (!plausiblySigned(timestamp, signature, Date.now() / 1000)) return new Response("bad signature", { status: 401 });
      if (Number(request.headers.get("content-length") ?? 0) > MAX_BODY_BYTES) return new Response("too large", { status: 413 });
      const body = await readLimited(request.body);
      if (body === null) return new Response("too large", { status: 413 });
      if (!await verifySlack(this.#options.signingSecret, timestamp, signature, body, Date.now() / 1000)) {
        return new Response("bad signature", { status: 401 });
      }
      let payload: unknown;
      try { payload = JSON.parse(body); } catch { return new Response("bad json", { status: 400 }); }
      if (payload && typeof payload === "object" && "type" in payload && payload.type === "url_verification"
        && "challenge" in payload && typeof payload.challenge === "string") {
        return new Response(payload.challenge, { headers: { "content-type": "text/plain" } });
      }
      const bell = doorbellOf(payload, this.#options.teamId);
      if (bell) await this.#backend().ring(bell);
      return new Response(null, { status: 200 });
    }
    if (url.pathname === "/stream" || url.pathname === "/health" || url.pathname === "/ws") {
      const bearer = safeEqual(request.headers.get("authorization") ?? "", `Bearer ${this.#options.token}`);
      const socket = url.pathname === "/ws" && protocolAuthorized(request.headers.get("sec-websocket-protocol"), this.#options.token);
      if (!bearer && !socket) return new Response("unauthorized", { status: 401 });
      if (request.method !== "GET") return new Response("method not allowed", { status: 405 });
      if (url.pathname === "/ws" && request.headers.get("upgrade")?.toLowerCase() !== "websocket") {
        return new Response("upgrade required", { status: 426 });
      }
      return this.#backend().fetch(request);
    }
    return new Response("not found", { status: 404 });
  };

  /** Close in-memory connections/timers. An injected backend remains caller-owned. */
  close(): void {
    this.#memory?.close();
    this.#memory = undefined;
  }
}

export type { Doorbell };
export { RELAY_PROTOCOL, VERSION } from "./version.ts";
