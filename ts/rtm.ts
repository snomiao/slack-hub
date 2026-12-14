import { type Json, userInfoPair, clientBoot as clientBootImpl } from "./slack.ts";
import { resolveDateMarkup, resolveMentions } from "./format.ts";
import { phiDelay } from "./stream.ts";

export type RtmPollOpts = {
  thread?: string;
  watchThread?: string;
  me?: boolean;
  myUserId?: string;
  /** Called once the socket is open and the stream is live. */
  onLive?: () => void;
};

/**
 * What became of the RTM stream.
 *
 * The caller needs this to say WHY a tail went quiet: an RTM that never came
 * up and an RTM that came up and then dropped are different problems, and
 * neither of them is "no messages arrived". A watcher that cannot tell those
 * apart trusts a silence it should not.
 */
export type RtmOutcome = {
  /** Did the socket open at any point? */
  connected: boolean;
  /** How many attempts were made. */
  attempts: number;
  /** Why the last attempt ended. Absent only when the tail was aborted. */
  error?: string;
};

/** How a stream ended: `error` is set when it ended badly. */
type StreamEnd = { connected: boolean; error?: string };

/**
 * Why a socket failed, in words the Rust runtime can say too.
 *
 * The two runtimes must agree on the line byte for byte (the parity suite
 * compares them), and the detail each one has is its own — bun names the URL
 * it could not reach, the Rust runtime knows the handshake. So the reason is
 * a shared vocabulary, and the detail that IS the same on both sides (what
 * Slack answered) is passed through untouched.
 */
const SOCKET_WOULD_NOT_OPEN = "the socket could not be opened";
const CONNECTION_CLOSED = "the connection closed";

// A message is a thread reply (not a root/broadcast) when it carries a
// thread_ts that differs from its own ts.
function isThreadReply(m: Record<string, Json>): boolean {
  const ts = typeof m.ts === "string" ? m.ts : "";
  const tts = typeof m.thread_ts === "string" ? m.thread_ts : "";
  return tts !== "" && tts !== ts;
}

// Minimal WebSocket interface — avoids requiring DOM lib in tsconfig
interface WsLike {
  addEventListener(type: string, handler: (event: unknown) => void): void;
  send(data: string): void;
  close(): void;
}
interface WsConstructor {
  new(url: string): WsLike;
}

function slackTsToIso(tsRaw: string): string {
  const [secStr, fracStr = "000000"] = tsRaw.split(".");
  const d = new Date(Number(secStr) * 1000);
  const y = d.getUTCFullYear();
  const mo = String(d.getUTCMonth() + 1).padStart(2, "0");
  const da = String(d.getUTCDate()).padStart(2, "0");
  const h = String(d.getUTCHours()).padStart(2, "0");
  const mi = String(d.getUTCMinutes()).padStart(2, "0");
  const s = String(d.getUTCSeconds()).padStart(2, "0");
  const frac = fracStr.padEnd(6, "0").slice(0, 6);
  return `${y}-${mo}-${da}T${h}:${mi}:${s}.${frac}`;
}

async function formatRtmLine(
  token: string,
  m: Record<string, Json>,
  cache: Map<string, string>,
): Promise<string> {
  const rawTs = typeof m.ts === "string" ? m.ts : "0.000000";
  const stamp = slackTsToIso(rawTs);
  let handle = "?";
  if (typeof m.user === "string") {
    const uid = m.user;
    const handleKey = "@" + uid;
    if (!cache.has(handleKey)) {
      const [, h] = await userInfoPair(token, uid);
      cache.set(handleKey, h);
    }
    handle = cache.get(handleKey) ?? uid;
  } else if (typeof m.username === "string") {
    handle = m.username;
  }
  const raw = typeof m.text === "string" ? m.text : "";
  const resolved = resolveDateMarkup(await resolveMentions(token, raw, cache));
  const lines = resolved.split("\n");
  const body = lines[0] + (lines.length > 1 ? "\n" + lines.slice(1).map((l) => `  ${l}`).join("\n") : "");
  const mark = isThreadReply(m) ? "↳ " : "";
  return `${stamp}  ${mark}@${handle}:  ${body}`;
}

async function connectAndStream(
  WS: WsConstructor,
  token: string,
  wsUrl: string,
  channelId: string,
  opts: RtmPollOpts,
  seen: Set<string>,
  cache: Map<string, string>,
  signal?: AbortSignal,
): Promise<StreamEnd> {
  // If already aborted before we even create the WS, resolve immediately.
  if (signal?.aborted) return { connected: false };
  return new Promise<StreamEnd>((resolve) => {
    // The first of open/close/error decides how the attempt ended: an error
    // event is usually followed by a close, and only the first one is the
    // reason the stream stopped.
    let opened = false;
    let settled = false;
    const finish = (end: StreamEnd): void => {
      if (settled) return;
      settled = true;
      resolve(end);
    };
    const ws = new WS(wsUrl);

    signal?.addEventListener("abort", () => {
      finish({ connected: opened });
      ws.close();
    }, { once: true } as AddEventListenerOptions);

    ws.addEventListener("open", () => {
      opened = true;
      process.stderr.write("Connected via RTM (experimental).\n");
      opts.onLive?.();
    });

    ws.addEventListener("close", () => {
      if (opened) {
        // The stream was up and then ended. The connect itself was fine.
        finish({ connected: true, error: CONNECTION_CLOSED });
        return;
      }
      finish({ connected: false, error: SOCKET_WOULD_NOT_OPEN });
    });

    ws.addEventListener("error", () => {
      finish({
        connected: opened,
        error: opened ? CONNECTION_CLOSED : SOCKET_WOULD_NOT_OPEN,
      });
    });

    ws.addEventListener("message", (event: unknown) => {
      void (async () => {
        try {
          let data: Record<string, Json>;
          try {
            data = JSON.parse(String((event as { data?: unknown }).data)) as Record<string, Json>;
          } catch {
            return;
          }

          const type = typeof data.type === "string" ? data.type : "";

          if (type === "ping") {
            ws.send(JSON.stringify({ type: "pong", reply_to: data.id ?? 0 }));
            return;
          }

          if (type !== "message") return;

          const msgChannel = typeof data.channel === "string" ? data.channel : "";
          if (msgChannel !== channelId) return;

          const ts = typeof data.ts === "string" ? data.ts : "";
          if (!ts || seen.has(ts)) return;

          const subtype = typeof data.subtype === "string" ? data.subtype : "";
          if (subtype === "message_changed" || subtype === "message_deleted") return;

          if (opts.thread) {
            const parentTs = typeof data.thread_ts === "string" ? data.thread_ts : ts;
            if (parentTs !== opts.thread && ts !== opts.thread) return;
          }

          // --watch-thread: keep all top-level posts plus the watched thread's
          // replies; drop replies addressed to other threads.
          if (opts.watchThread && isThreadReply(data)) {
            const tts = typeof data.thread_ts === "string" ? data.thread_ts : "";
            if (tts !== opts.watchThread) return;
          }

          if (opts.me && opts.myUserId) {
            const text = typeof data.text === "string" ? data.text : "";
            if (!text.includes(`<@${opts.myUserId}>`)) return;
          }

          seen.add(ts);
          if (seen.size > 1000) {
            const oldest = seen.values().next().value;
            if (oldest !== undefined) seen.delete(oldest);
          }

          const line = await formatRtmLine(token, data, cache);
          process.stdout.write(line + "\n");
        } catch (e: unknown) {
          process.stderr.write(`RTM message error: ${e instanceof Error ? e.message : String(e)}\n`);
        }
      })();
    });
  });
}

const MAX_RETRIES = 3;
/** The first retry waits this long; every later one grows by φ (ts/stream.ts phiDelay). */
const RETRY_BASE_MS = 2000;
/** The backoff never waits longer than this. */
const RETRY_CAP_MS = 30_000;

export const _internals = {
  sleep: (ms: number): Promise<void> => new Promise((res) => setTimeout(res, ms)),
  clientBoot: clientBootImpl,
  getWebSocket: (): WsConstructor | undefined => {
    const ws = (globalThis as Record<string, unknown>).WebSocket;
    return typeof ws === "function" ? ws as WsConstructor : undefined;
  },
};

export async function tailRTMImpl(
  token: string,
  cookie: string,
  channelId: string,
  opts: RtmPollOpts,
  seen: Set<string>,
  cache: Map<string, string>,
  signal?: AbortSignal,
): Promise<RtmOutcome> {
  const WS = _internals.getWebSocket();
  if (!WS) {
    // Say so. A runtime without WebSocket support is a reason, not a silence.
    const error = "this runtime has no WebSocket support";
    process.stderr.write(`RTM unavailable: ${error}\n`);
    return { connected: false, attempts: 0, error };
  }

  let connected = false;
  let lastError: string | undefined;
  let attempts = 0;

  for (let attempt = 0; attempt < MAX_RETRIES; attempt++) {
    if (signal?.aborted) break;
    attempts++;

    let reason: string;
    try {
      const { wsUrl } = await _internals.clientBoot(token, cookie);
      const end = await connectAndStream(WS, token, wsUrl, channelId, opts, seen, cache, signal);
      if (end.connected) connected = true;
      // A stream that opened and then closed is a dropped connection, not a
      // clean end: reconnect, but say what happened.
      reason = end.error ?? CONNECTION_CLOSED;
    } catch (e: unknown) {
      reason = e instanceof Error ? e.message : String(e);
    }

    if (signal?.aborted) break;
    lastError = reason;

    const more = attempt < MAX_RETRIES - 1;
    const wait = more ? phiDelay(attempt + 1, RETRY_BASE_MS, RETRY_CAP_MS) : 0;
    process.stderr.write(
      `RTM attempt ${attempt + 1}/${MAX_RETRIES} failed: ${reason}` +
      (more ? ` — retrying in ${(wait / 1000).toFixed(1)}s` : "") +
      "\n",
    );
    if (!more) break;
    await _internals.sleep(wait);
  }

  return { connected, attempts, ...(lastError !== undefined ? { error: lastError } : {}) };
}
