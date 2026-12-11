import { resumePoint } from "../worker/src/hub.ts";
import type { Doorbell } from "../worker/src/slack.ts";
import type { RelayBackend, SlackHubWorkerOptions } from "./worker.ts";
import { RELAY_PROTOCOL, VERSION } from "./version.ts";

type Event = { seq: number; at: number; key: string; bell: Doorbell };
type Client = { controller: ReadableStreamDefaultController<Uint8Array>; stop(): void; cleanup(): void };
const encode = new TextEncoder();

/** Bounded single-process store. Persistent/multi-instance servers inject a backend. */
export class MemoryRelay implements RelayBackend {
  readonly #retention: number;
  readonly #maxEvents: number;
  readonly #maxClients: number;
  readonly #epoch = crypto.randomUUID();
  readonly #clients = new Set<Client>();
  readonly #keys = new Set<string>();
  #events: Event[] = [];
  #seq = 0;
  #expiry: ReturnType<typeof setTimeout> | undefined;
  #keepalive: ReturnType<typeof setInterval> | undefined;

  constructor(options: SlackHubWorkerOptions) {
    this.#retention = options.retentionSec ?? 3600;
    this.#maxEvents = options.maxEvents ?? 10_000;
    this.#maxClients = options.maxClients ?? 16;
  }

  #prune(): void {
    const cutoff = Date.now() - this.#retention * 1000;
    while (this.#events.length && (this.#events[0]!.at <= cutoff || this.#events.length > this.#maxEvents)) {
      this.#keys.delete(this.#events.shift()!.key);
    }
    if (this.#expiry !== undefined) clearTimeout(this.#expiry);
    this.#expiry = undefined;
    if (this.#events.length) {
      this.#expiry = setTimeout(() => this.#prune(), Math.min(2_147_483_647, Math.max(1, this.#events[0]!.at + this.#retention * 1000 - Date.now())));
      unref(this.#expiry);
    }
  }

  ring(bell: Doorbell): void {
    this.#prune();
    const at = Date.now();
    const key = `${bell.channel}:${bell.ts}:${bell.kind === "reaction" ? `r:${bell.rid ?? at}` : ""}`;
    if (this.#keys.has(key)) return;
    this.#keys.add(key);
    const event: Event = { seq: ++this.#seq, at, key, bell };
    this.#events.push(event);
    this.#prune();
    this.#broadcast(frame(event));
  }

  fetch(request: Request): Response {
    this.#prune();
    const url = new URL(request.url);
    const oldest = this.#events[0]?.seq ?? null;
    if (url.pathname === "/health") return Response.json({
      ok: true, epoch: this.#epoch, latest: this.#seq, oldest, clients: this.#clients.size,
      websocket_clients: 0, sse_clients: this.#clients.size, retention_sec: this.#retention,
      version: VERSION, protocol: RELAY_PROTOCOL,
    });
    // A runtime's upgrade API is deliberately not assumed. The shared client
    // falls back to SSE; an injected backend can implement /ws itself.
    if (url.pathname === "/ws") return new Response("WebSocket unavailable; use /stream", { status: 426 });
    if (this.#clients.size >= this.#maxClients) return new Response("too many clients", { status: 503 });
    const { from, gap } = resumePoint(url.searchParams.get("after") ?? request.headers.get("last-event-id"),
      url.searchParams.get("epoch"), this.#epoch, oldest, this.#seq);
    let client: Client | undefined;
    const stream = new ReadableStream<Uint8Array>({
      start: (controller) => {
        const stop = (): void => { if (client) this.#drop(client); };
        client = { controller, stop, cleanup: () => request.signal.removeEventListener("abort", stop) };
        this.#clients.add(client);
        request.signal.addEventListener("abort", stop, { once: true });
        controller.enqueue(encode.encode(`event: hello\ndata: ${JSON.stringify({ seq: from, gap, retention_sec: this.#retention, epoch: this.#epoch, version: VERSION, protocol: RELAY_PROTOCOL })}\n\n`));
        for (const event of this.#events) if (event.seq > from) controller.enqueue(encode.encode(frame(event)));
        if (request.signal.aborted) stop();
      },
      cancel: () => { if (client) this.#drop(client, false); },
    }, { highWaterMark: this.#maxEvents + 64 });
    // Each connection queues at most one retained backlog plus 64 live frames.
    if (this.#clients.size) {
      this.#keepalive ??= setInterval(() => this.#broadcast(": ka\n\n"), 25_000);
      unref(this.#keepalive);
    }
    return new Response(stream, { headers: {
      "content-type": "text/event-stream", "cache-control": "no-store", "x-accel-buffering": "no",
    } });
  }

  #broadcast(chunk: string): void {
    for (const client of this.#clients) {
      if ((client.controller.desiredSize ?? 0) <= 0) { client.stop(); continue; }
      try { client.controller.enqueue(encode.encode(chunk)); } catch { client.stop(); }
    }
  }

  #drop(client: Client, close = true): void {
    if (!this.#clients.delete(client)) return;
    client.cleanup();
    if (close) { try { client.controller.close(); } catch { /* already cancelled */ } }
    if (!this.#clients.size) {
      if (this.#keepalive !== undefined) clearInterval(this.#keepalive);
      this.#keepalive = undefined;
    }
  }

  close(): void {
    for (const client of this.#clients) client.stop();
    if (this.#expiry !== undefined) clearTimeout(this.#expiry);
    if (this.#keepalive !== undefined) clearInterval(this.#keepalive);
    this.#events = [];
    this.#keys.clear();
  }
}

function frame(event: Event): string {
  return `id: ${event.seq}\nevent: bell\ndata: ${JSON.stringify(event.bell)}\n\n`;
}

function unref(timer: unknown): void {
  if (timer !== null && typeof timer === "object" && "unref" in timer && typeof timer.unref === "function") timer.unref();
}
