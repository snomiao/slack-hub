import { describe, test, expect, beforeAll, afterAll, beforeEach, afterEach, vi } from "./harness.ts";
import { tailRTMImpl, _internals } from "../ts/rtm.ts";
import { startMock, type MockHandle } from "./mock.ts";

// Minimal in-process WebSocket stand-in for unit tests
class FakeWS {
  private readonly _handlers = new Map<string, Array<(event: unknown) => void>>();
  readonly sentMessages: string[] = [];
  readonly url: string;

  constructor(url: string) {
    this.url = url;
    // Fire "open" after current synchronous setup completes
    Promise.resolve().then(() => this._emit("open", {}));
  }

  hasHandler(type: string): boolean { return (this._handlers.get(type) ?? []).length > 0; }

  addEventListener(type: string, handler: (event: unknown) => void): void {
    const arr = this._handlers.get(type) ?? [];
    arr.push(handler);
    this._handlers.set(type, arr);
  }

  send(data: string): void { this.sentMessages.push(data); }

  close(): void { this._emit("close", {}); }

  _emit(type: string, event: unknown): void {
    for (const h of this._handlers.get(type) ?? []) h(event);
  }

  simulateMessage(data: object): void {
    this._emit("message", { data: JSON.stringify(data) });
  }

  simulateError(): void { this._emit("error", new Error("ws error")); }
}

/** Poll a condition instead of sleeping a guessed constant. Returns as soon as
 *  it holds; gives up after ~2s so a genuine failure still fails the test. */
async function waitUntil(cond: () => boolean): Promise<void> {
  for (let i = 0; i < 2000; i++) {
    if (cond()) return;
    await new Promise((r) => setTimeout(r, 1));
  }
}

/** Wait until the socket exists AND has registered its message handler.
 *  A single `await Promise.resolve()` used to stand in for this, and it is one
 *  tick — enough under vitest by luck, not enough under bun, where the awaits
 *  inside tailRTMImpl land differently. When it was short, `simulateMessage`
 *  fired into a socket with no listener and the frame was dropped: the test saw
 *  empty output, and the still-running loop then wrote into the NEXT test's
 *  stdout spy. Waiting on the observable condition removes the guess. */
async function waitForWs(getInstance: () => FakeWS | undefined): Promise<FakeWS> {
  for (let i = 0; i < 500; i++) {
    const ws = getInstance();
    if (ws?.hasHandler("message")) return ws;
    await new Promise((r) => setTimeout(r, 1));
  }
  throw new Error("RTM socket never registered a message handler");
}

// Helper: create a WS class that exposes the latest instance
function makeWsClass(): [typeof FakeWS, () => FakeWS | undefined] {
  let last: FakeWS | undefined;
  class TrackedWS extends FakeWS {
    constructor(url: string) { super(url); last = this; }
  }
  return [TrackedWS, () => last];
}

describe("tailRTMImpl", () => {
  // Captured before beforeAll installs spies — gives direct access to real implementations.
  const { getWebSocket: realGetWebSocket, sleep: realSleep } = _internals;

  let mock: MockHandle;

  beforeAll(async () => {
    mock = await startMock({
      inline: {
        "users.info__user=U00000001": {
          ok: true,
          user: { id: "U00000001", name: "alice", profile: { display_name: "Alice" } },
        },
        "users.info__user=U00000002": {
          ok: true,
          user: { id: "U00000002", name: "bob", profile: { display_name: "Bob" } },
        },
      },
    });
    process.env.SLACK_API_BASE = `${mock.baseUrl}/api`;
    vi.spyOn(_internals, "sleep").mockResolvedValue(undefined);
  });

  afterAll(async () => {
    await mock.stop();
    delete process.env.SLACK_API_BASE;
    vi.restoreAllMocks();
  });

  test("returns immediately when WebSocket not available", async () => {
    vi.spyOn(_internals, "getWebSocket").mockReturnValue(undefined);
    const bootSpy = vi.spyOn(_internals, "clientBoot").mockResolvedValue({ wsUrl: "ws://fake", selfId: "" });
    await tailRTMImpl("xoxc-fake", "xoxd-cookie", "C00000001", {}, new Set(), new Map());
    expect(bootSpy).not.toHaveBeenCalled();
  });

  test("returns after all retries when clientBoot fails", async () => {
    const [WS, getInstance] = makeWsClass();
    vi.spyOn(_internals, "getWebSocket").mockReturnValue(WS as never);
    vi.spyOn(_internals, "clientBoot").mockRejectedValue(new Error("boot failed"));
    const sleepSpy = vi.spyOn(_internals, "sleep");
    sleepSpy.mockClear();

    await tailRTMImpl("xoxc-fake", "xoxd-cookie", "C00000001", {}, new Set(), new Map());

    expect(sleepSpy).toHaveBeenCalledTimes(2); // MAX_RETRIES - 1 = 2 sleeps between 3 attempts
    expect(getInstance()).toBeUndefined(); // no WS created — boot failed before connect
  });

  test("sends pong in response to ping", async () => {
    const [WS, getInstance] = makeWsClass();
    const ac = new AbortController();
    vi.spyOn(_internals, "getWebSocket").mockReturnValue(WS as never);
    vi.spyOn(_internals, "clientBoot").mockResolvedValue({ wsUrl: "ws://ping-test", selfId: "" });

    const rtmPromise = tailRTMImpl("xoxc-fake", "xoxd-cookie", "C00000001", {}, new Set(), new Map(), ac.signal);

    await Promise.resolve(); // let open fire
    getInstance()!.simulateMessage({ type: "ping", id: 42 });
    await Promise.resolve(); // let handler process
    ac.abort();
    await rtmPromise;

    const pongs = getInstance()!.sentMessages.filter((m) => {
      try { return JSON.parse(m).type === "pong"; } catch { return false; }
    });
    expect(pongs.length).toBeGreaterThan(0);
    expect(JSON.parse(pongs[0]!).reply_to).toBe(42);
  });

  test("streams message from target channel and writes output", async () => {
    const [WS, getInstance] = makeWsClass();
    const ac = new AbortController();
    vi.spyOn(_internals, "getWebSocket").mockReturnValue(WS as never);
    vi.spyOn(_internals, "clientBoot").mockResolvedValue({ wsUrl: "ws://stream-test", selfId: "" });

    const output: string[] = [];
    const writeSpy = vi.spyOn(process.stdout, "write").mockImplementation((chunk) => {
      output.push(String(chunk));
      ac.abort();
      return true;
    });

    const rtmPromise = tailRTMImpl("xoxc-fake", "xoxd-cookie", "C00000001", {}, new Set(), new Map(), ac.signal);

    await Promise.resolve(); // let open fire
    getInstance()!.simulateMessage({
      type: "message",
      channel: "C00000001",
      user: "U00000001",
      text: "hello rtm\nsecond line",
      ts: "1700000001.000000",
    });

    await rtmPromise;
    writeSpy.mockRestore();

    expect(output.join("")).toContain("hello rtm");
    expect(output.join("")).toContain("second line");
  });

  test("ignores messages from other channels", async () => {
    const [WS, getInstance] = makeWsClass();
    const ac = new AbortController();
    vi.spyOn(_internals, "getWebSocket").mockReturnValue(WS as never);
    vi.spyOn(_internals, "clientBoot").mockResolvedValue({ wsUrl: "ws://chan-test", selfId: "" });

    const output: string[] = [];
    const writeSpy = vi.spyOn(process.stdout, "write").mockImplementation((chunk) => {
      output.push(String(chunk));
      return true;
    });

    const rtmPromise = tailRTMImpl("xoxc-fake", "xoxd-cookie", "C00000001", {}, new Set(), new Map(), ac.signal);

    await Promise.resolve(); // let open fire
    getInstance()!.simulateMessage({
      type: "message",
      channel: "C99999999", // wrong channel
      user: "U00000001",
      text: "wrong channel msg",
      ts: "1700000002.000000",
    });
    await Promise.resolve();
    ac.abort();
    await rtmPromise;
    writeSpy.mockRestore();

    expect(output.join("")).not.toContain("wrong channel msg");
  });

  test("skips already-seen ts", async () => {
    const [WS, getInstance] = makeWsClass();
    const ac = new AbortController();
    vi.spyOn(_internals, "getWebSocket").mockReturnValue(WS as never);
    vi.spyOn(_internals, "clientBoot").mockResolvedValue({ wsUrl: "ws://dedup-test", selfId: "" });

    const seen = new Set(["1700000003.000000"]);
    const output: string[] = [];
    const writeSpy = vi.spyOn(process.stdout, "write").mockImplementation((chunk) => {
      output.push(String(chunk));
      return true;
    });

    const rtmPromise = tailRTMImpl("xoxc-fake", "xoxd-cookie", "C00000001", {}, seen, new Map(), ac.signal);

    await waitForWs(getInstance);
    getInstance()!.simulateMessage({
      type: "message",
      channel: "C00000001",
      user: "U00000001",
      text: "duplicate message",
      ts: "1700000003.000000",
    });
    await Promise.resolve();
    ac.abort();
    await rtmPromise;
    writeSpy.mockRestore();

    expect(output.join("")).not.toContain("duplicate message");
  });

  test("ignores message_changed subtype", async () => {
    const [WS, getInstance] = makeWsClass();
    const ac = new AbortController();
    vi.spyOn(_internals, "getWebSocket").mockReturnValue(WS as never);
    vi.spyOn(_internals, "clientBoot").mockResolvedValue({ wsUrl: "ws://subtype-test", selfId: "" });

    const output: string[] = [];
    const writeSpy = vi.spyOn(process.stdout, "write").mockImplementation((chunk) => {
      output.push(String(chunk));
      return true;
    });

    const rtmPromise = tailRTMImpl("xoxc-fake", "xoxd-cookie", "C00000001", {}, new Set(), new Map(), ac.signal);

    await waitForWs(getInstance);
    getInstance()!.simulateMessage({
      type: "message",
      subtype: "message_changed",
      channel: "C00000001",
      user: "U00000001",
      text: "edited",
      ts: "1700000004.000000",
    });
    await Promise.resolve();
    ac.abort();
    await rtmPromise;
    writeSpy.mockRestore();

    expect(output.join("")).not.toContain("edited");
  });

  test("aborts cleanly via signal — no retries after abort", async () => {
    const [WS] = makeWsClass();
    const ac = new AbortController();
    vi.spyOn(_internals, "getWebSocket").mockReturnValue(WS as never);
    vi.spyOn(_internals, "clientBoot").mockResolvedValue({ wsUrl: "ws://abort-test", selfId: "" });
    const sleepSpy = vi.spyOn(_internals, "sleep");
    sleepSpy.mockClear();

    // Pre-abort so the very first signal check in the loop fires immediately.
    ac.abort();
    await tailRTMImpl("xoxc-fake", "xoxd-cookie", "C00000001", {}, new Set(), new Map(), ac.signal);

    expect(sleepSpy).not.toHaveBeenCalled();
  });

  test("retries after WebSocket closes unexpectedly then aborts", async () => {
    let instanceCount = 0;
    let lastWs: FakeWS | undefined;
    class CountedWS extends FakeWS {
      constructor(url: string) {
        super(url);
        instanceCount++;
        lastWs = this;
      }
    }
    const ac = new AbortController();
    vi.spyOn(_internals, "getWebSocket").mockReturnValue(CountedWS as never);
    vi.spyOn(_internals, "clientBoot").mockResolvedValue({ wsUrl: "ws://retry-test", selfId: "" });

    const rtmPromise = tailRTMImpl("xoxc-fake", "xoxd-cookie", "C00000001", {}, new Set(), new Map(), ac.signal);

    await Promise.resolve(); // attempt 1 open
    lastWs!.close(); // unexpected close → attempt 2 starts
    await Promise.resolve();
    await Promise.resolve(); // sleep mock + boot resolves
    ac.abort(); // abort during attempt 2
    await rtmPromise;

    expect(instanceCount).toBeGreaterThanOrEqual(1);
  });

  test("seen set cap evicts at 1000 during RTM", async () => {
    const [WS, getInstance] = makeWsClass();
    const ac = new AbortController();
    vi.spyOn(_internals, "getWebSocket").mockReturnValue(WS as never);
    vi.spyOn(_internals, "clientBoot").mockResolvedValue({ wsUrl: "ws://cap-test", selfId: "" });

    // Pre-fill seen to 1000
    const seen = new Set<string>(Array.from({ length: 1000 }, (_, i) => `${1700000000 + i}.000000`));
    const output: string[] = [];
    const writeSpy = vi.spyOn(process.stdout, "write").mockImplementation((chunk) => {
      output.push(String(chunk));
      ac.abort();
      return true;
    });

    const rtmPromise = tailRTMImpl("xoxc-fake", "xoxd-cookie", "C00000001", {}, seen, new Map(), ac.signal);
    await waitForWs(getInstance);
    getInstance()!.simulateMessage({
      type: "message",
      channel: "C00000001",
      user: "U00000001",
      text: "cap test msg",
      ts: "1700001000.000001", // new ts, not in seen
    });
    await rtmPromise;
    writeSpy.mockRestore();

    expect(output.join("")).toContain("cap test msg");
    expect(seen.size).toBe(1000); // evicted one, added one
  });

  test("bot message (no user field) uses username", async () => {
    const [WS, getInstance] = makeWsClass();
    const ac = new AbortController();
    vi.spyOn(_internals, "getWebSocket").mockReturnValue(WS as never);
    vi.spyOn(_internals, "clientBoot").mockResolvedValue({ wsUrl: "ws://bot-test", selfId: "" });

    const output: string[] = [];
    const writeSpy = vi.spyOn(process.stdout, "write").mockImplementation((chunk) => {
      output.push(String(chunk));
      ac.abort();
      return true;
    });

    const rtmPromise = tailRTMImpl("xoxc-fake", "xoxd-cookie", "C00000001", {}, new Set(), new Map(), ac.signal);
    await waitForWs(getInstance);
    getInstance()!.simulateMessage({
      type: "message",
      channel: "C00000001",
      username: "mybot",
      text: "bot says hi",
      ts: "1700000010.000000",
    });
    await rtmPromise;
    writeSpy.mockRestore();

    expect(output.join("")).toContain("mybot");
  });

  test("thread filter passes matching thread message", async () => {
    const [WS, getInstance] = makeWsClass();
    const ac = new AbortController();
    vi.spyOn(_internals, "getWebSocket").mockReturnValue(WS as never);
    vi.spyOn(_internals, "clientBoot").mockResolvedValue({ wsUrl: "ws://thread-test", selfId: "" });

    const output: string[] = [];
    const writeSpy = vi.spyOn(process.stdout, "write").mockImplementation((chunk) => {
      output.push(String(chunk));
      ac.abort();
      return true;
    });

    const rtmPromise = tailRTMImpl(
      "xoxc-fake", "xoxd-cookie", "C00000001",
      { thread: "1700000000.000000" },
      new Set(), new Map(), ac.signal,
    );
    await waitForWs(getInstance);
    getInstance()!.simulateMessage({
      type: "message",
      channel: "C00000001",
      user: "U00000001",
      text: "thread reply",
      ts: "1700000011.000000",
      thread_ts: "1700000000.000000",
    });
    await rtmPromise;
    writeSpy.mockRestore();

    expect(output.join("")).toContain("thread reply");
  });

  test("thread filter blocks non-matching thread message", async () => {
    const [WS, getInstance] = makeWsClass();
    const ac = new AbortController();
    vi.spyOn(_internals, "getWebSocket").mockReturnValue(WS as never);
    vi.spyOn(_internals, "clientBoot").mockResolvedValue({ wsUrl: "ws://thread-block-test", selfId: "" });

    const output: string[] = [];
    const writeSpy = vi.spyOn(process.stdout, "write").mockImplementation((chunk) => {
      output.push(String(chunk));
      return true;
    });

    const rtmPromise = tailRTMImpl(
      "xoxc-fake", "xoxd-cookie", "C00000001",
      { thread: "1700000000.000000" },
      new Set(), new Map(), ac.signal,
    );
    await waitForWs(getInstance);
    getInstance()!.simulateMessage({
      type: "message",
      channel: "C00000001",
      user: "U00000001",
      text: "wrong thread reply",
      ts: "1700000012.000000",
      thread_ts: "1700000999.000000", // different thread
    });
    await Promise.resolve();
    ac.abort();
    await rtmPromise;
    writeSpy.mockRestore();

    expect(output.join("")).not.toContain("wrong thread reply");
  });

  test("watch-thread passes top-level posts and the watched thread's replies (annotated)", async () => {
    const [WS, getInstance] = makeWsClass();
    const ac = new AbortController();
    vi.spyOn(_internals, "getWebSocket").mockReturnValue(WS as never);
    vi.spyOn(_internals, "clientBoot").mockResolvedValue({ wsUrl: "ws://watch-test", selfId: "" });

    const output: string[] = [];
    const writeSpy = vi.spyOn(process.stdout, "write").mockImplementation((chunk) => {
      output.push(String(chunk));
      return true;
    });

    const rtmPromise = tailRTMImpl(
      "xoxc-fake", "xoxd-cookie", "C00000001",
      { watchThread: "1700000000.000000" },
      new Set(), new Map(), ac.signal,
    );
    await waitForWs(getInstance);
    // A brand new top-level post (no thread_ts) must pass.
    getInstance()!.simulateMessage({
      type: "message",
      channel: "C00000001",
      user: "U00000001",
      text: "new top level post",
      ts: "1700000020.000000",
    });
    await waitForWs(getInstance);
    // A reply to the watched thread must pass and be annotated.
    getInstance()!.simulateMessage({
      type: "message",
      channel: "C00000001",
      user: "U00000002",
      text: "watched reply",
      ts: "1700000021.000000",
      thread_ts: "1700000000.000000",
    });
    await new Promise((r) => setTimeout(r, 50));
    ac.abort();
    await rtmPromise;
    writeSpy.mockRestore();

    const joined = output.join("");
    expect(joined).toContain("new top level post");
    expect(joined).toContain("watched reply");
    expect(joined).toContain("↳"); // reply annotation
  });

  test("watch-thread blocks replies to other threads", async () => {
    const [WS, getInstance] = makeWsClass();
    const ac = new AbortController();
    vi.spyOn(_internals, "getWebSocket").mockReturnValue(WS as never);
    vi.spyOn(_internals, "clientBoot").mockResolvedValue({ wsUrl: "ws://watch-block-test", selfId: "" });

    const output: string[] = [];
    const writeSpy = vi.spyOn(process.stdout, "write").mockImplementation((chunk) => {
      output.push(String(chunk));
      return true;
    });

    const rtmPromise = tailRTMImpl(
      "xoxc-fake", "xoxd-cookie", "C00000001",
      { watchThread: "1700000000.000000" },
      new Set(), new Map(), ac.signal,
    );
    await waitForWs(getInstance);
    getInstance()!.simulateMessage({
      type: "message",
      channel: "C00000001",
      user: "U00000002",
      text: "other thread reply",
      ts: "1700000022.000000",
      thread_ts: "1700000999.000000", // different thread
    });
    await Promise.resolve();
    ac.abort();
    await rtmPromise;
    writeSpy.mockRestore();

    expect(output.join("")).not.toContain("other thread reply");
  });

  test("me filter passes messages mentioning myUserId", async () => {
    const [WS, getInstance] = makeWsClass();
    const ac = new AbortController();
    vi.spyOn(_internals, "getWebSocket").mockReturnValue(WS as never);
    vi.spyOn(_internals, "clientBoot").mockResolvedValue({ wsUrl: "ws://me-test", selfId: "" });

    const output: string[] = [];
    const writeSpy = vi.spyOn(process.stdout, "write").mockImplementation((chunk) => {
      output.push(String(chunk));
      ac.abort();
      return true;
    });

    const rtmPromise = tailRTMImpl(
      "xoxc-fake", "xoxd-cookie", "C00000001",
      { me: true, myUserId: "U00000001" },
      new Set(), new Map(), ac.signal,
    );
    await waitForWs(getInstance);
    getInstance()!.simulateMessage({
      type: "message",
      channel: "C00000001",
      user: "U00000002",
      text: "hey <@U00000001> ping",
      ts: "1700000013.000000",
    });
    await rtmPromise;
    writeSpy.mockRestore();

    expect(output.join("")).toContain("ping");
  });

  test("WS error resolves connectAndStream (no reject) and all 3 retries exhaust", async () => {
    let bootCallCount = 0;
    let lastWs: FakeWS | undefined;
    class ErrorWS extends FakeWS {
      constructor(url: string) {
        super(url);
        lastWs = this;
      }
    }
    vi.spyOn(_internals, "getWebSocket").mockReturnValue(ErrorWS as never);
    vi.spyOn(_internals, "clientBoot").mockImplementation(async () => {
      bootCallCount++;
      return { wsUrl: "ws://error-test", selfId: "" };
    });

    const rtmPromise = tailRTMImpl("xoxc-fake", "xoxd-cookie", "C00000001", {}, new Set(), new Map());

    // Drive all 3 attempts: after each open, simulate error → resolve → sleep → next attempt
    for (let i = 0; i < 3; i++) {
      await Promise.resolve(); // let open fire for this attempt
      lastWs!.simulateError();
      await new Promise((r) => setTimeout(r, 0)); // drain microtasks (sleep + clientBoot + open schedule)
    }

    await rtmPromise; // all 3 retries exhausted, function returns
    expect(bootCallCount).toBe(3);
  });

  test("_internals.sleep real impl: resolves after timeout", async () => {
    await realSleep(1); // covers the lambda body and inner (res) => setTimeout callback
  });

  test("_internals.getWebSocket: returns undefined when no global WebSocket", () => {
    const saved = (globalThis as Record<string, unknown>).WebSocket;
    delete (globalThis as Record<string, unknown>).WebSocket;
    try {
      expect(realGetWebSocket()).toBeUndefined();
    } finally {
      if (saved !== undefined) (globalThis as Record<string, unknown>).WebSocket = saved;
    }
  });

  test("_internals.getWebSocket: returns constructor when global WebSocket present", () => {
    const saved = (globalThis as Record<string, unknown>).WebSocket;
    class FakeGlobalWS {}
    (globalThis as Record<string, unknown>).WebSocket = FakeGlobalWS;
    try {
      expect(realGetWebSocket()).toBe(FakeGlobalWS as unknown as ReturnType<typeof realGetWebSocket>);
    } finally {
      (globalThis as Record<string, unknown>).WebSocket = saved;
    }
  });

  test("invalid JSON message is silently ignored", async () => {
    const [WS, getInstance] = makeWsClass();
    const ac = new AbortController();
    vi.spyOn(_internals, "getWebSocket").mockReturnValue(WS as never);
    vi.spyOn(_internals, "clientBoot").mockResolvedValue({ wsUrl: "ws://json-test", selfId: "" });
    const writeSpy = vi.spyOn(process.stdout, "write").mockImplementation(() => true);

    const rtmPromise = tailRTMImpl("xoxc-fake", "xoxd-cookie", "C00000001", {}, new Set(), new Map(), ac.signal);
    await waitForWs(getInstance);
    getInstance()!._emit("message", { data: "not-valid-json!!!" });
    await Promise.resolve();
    ac.abort();
    await rtmPromise;
    writeSpy.mockRestore();
  });

  test("message handler outer catch: logs RTM error to stderr", async () => {
    const [WS, getInstance] = makeWsClass();
    const ac = new AbortController();
    vi.spyOn(_internals, "getWebSocket").mockReturnValue(WS as never);
    vi.spyOn(_internals, "clientBoot").mockResolvedValue({ wsUrl: "ws://catch-test", selfId: "" });

    const errMessages: string[] = [];
    const writeSpy = vi.spyOn(process.stdout, "write").mockImplementation(() => {
      throw new Error("stdout error");
    });
    const errSpy = vi.spyOn(process.stderr, "write").mockImplementation((s) => {
      errMessages.push(String(s));
      return true;
    });

    const rtmPromise = tailRTMImpl("xoxc-fake", "xoxd-cookie", "C00000001", {}, new Set(), new Map(), ac.signal);
    await waitForWs(getInstance);
    getInstance()!.simulateMessage({
      type: "message",
      channel: "C00000001",
      user: "U00000001",
      text: "hello",
      ts: "1700000088.000000",
    });
    // Wait for the error to actually be reported rather than for a fixed 100ms:
    // the handler makes an HTTP round-trip to the in-process mock first, and a
    // loaded machine takes longer than any constant chosen here.
    await waitUntil(() => errMessages.some((m) => m.includes("RTM message error")));
    ac.abort();
    await rtmPromise;
    writeSpy.mockRestore();
    errSpy.mockRestore();

    expect(errMessages.some((m) => m.includes("RTM message error"))).toBe(true);
  });
});

// ──────────────────────────────────────────────────────────
// Why the stream failed, and how long the retries wait.
//
// A tail that dies says nothing, and a watcher cannot tell "no messages" from
// "the connection is gone" — that silence is what this covers.
// ──────────────────────────────────────────────────────────

describe("tailRTMImpl — failures are visible", () => {
  let mock: MockHandle;
  let errMessages: string[];

  beforeAll(async () => {
    mock = await startMock({ inline: {} });
    process.env.SLACK_API_BASE = `${mock.baseUrl}/api`;
  });

  afterAll(async () => {
    await mock.stop();
    delete process.env.SLACK_API_BASE;
    vi.restoreAllMocks();
  });

  beforeEach(() => {
    errMessages = [];
    vi.spyOn(process.stderr, "write").mockImplementation((s) => {
      errMessages.push(String(s));
      return true;
    });
  });

  afterEach(() => {
    vi.restoreAllMocks();
  });

  test("a failing boot is reported, not swallowed", async () => {
    const [WS] = makeWsClass();
    vi.spyOn(_internals, "getWebSocket").mockReturnValue(WS as never);
    vi.spyOn(_internals, "clientBoot").mockRejectedValue(new Error("invalid_auth"));
    vi.spyOn(_internals, "sleep").mockResolvedValue(undefined);

    const outcome = await tailRTMImpl("xoxc-fake", "xoxd-cookie", "C00000001", {}, new Set(), new Map());

    const said = errMessages.join("");
    expect(said).toContain("RTM attempt 1/3 failed: invalid_auth");
    expect(said).toContain("retrying in");
    expect(outcome.connected).toBe(false);
    expect(outcome.error).toBe("invalid_auth");
    expect(outcome.attempts).toBe(3);
  });

  test("the retries wait longer each time (phi backoff), not a flat delay", async () => {
    const [WS] = makeWsClass();
    vi.spyOn(_internals, "getWebSocket").mockReturnValue(WS as never);
    vi.spyOn(_internals, "clientBoot").mockRejectedValue(new Error("boom"));
    const sleepSpy = vi.spyOn(_internals, "sleep").mockResolvedValue(undefined);
    sleepSpy.mockClear();

    await tailRTMImpl("xoxc-fake", "xoxd-cookie", "C00000001", {}, new Set(), new Map());

    // Two waits between three attempts, and each one longer than the last.
    const waits = sleepSpy.mock.calls.map((c) => c[0] as number);
    expect(waits).toEqual([2000, 3236]);
  });

  test("a socket that errors says so", async () => {
    const [WS, getInstance] = makeWsClass();
    vi.spyOn(_internals, "getWebSocket").mockReturnValue(WS as never);
    vi.spyOn(_internals, "clientBoot").mockResolvedValue({ wsUrl: "ws://err", selfId: "" });
    vi.spyOn(_internals, "sleep").mockResolvedValue(undefined);

    const rtmPromise = tailRTMImpl("xoxc-fake", "xoxd-cookie", "C00000001", {}, new Set(), new Map());
    // Every attempt opens a socket of its own, so each one has to fail for the
    // loop to come to an end.
    for (let i = 0; i < 3; i++) {
      await waitForWs(getInstance);
      getInstance()!.simulateError();
      await new Promise((r) => setTimeout(r, 0));
    }
    await rtmPromise;

    // The socket was up when it errored, so it is a dropped connection.
    expect(errMessages.join("")).toContain("the connection closed");
  });

  test("a socket that never opens says the socket could not be opened", async () => {
    // A socket that fails before it ever connects: no "open" at all.
    const made: NeverOpens[] = [];
    class NeverOpens {
      private readonly _handlers = new Map<string, Array<(event: unknown) => void>>();
      constructor(_url: string) { made.push(this); }
      addEventListener(type: string, handler: (event: unknown) => void): void {
        const arr = this._handlers.get(type) ?? [];
        arr.push(handler);
        this._handlers.set(type, arr);
      }
      send(): void {}
      close(): void {}
      simulateError(): void {
        for (const h of this._handlers.get("error") ?? []) h(new Error("ws error"));
      }
    }
    vi.spyOn(_internals, "getWebSocket").mockReturnValue(NeverOpens as never);
    vi.spyOn(_internals, "clientBoot").mockResolvedValue({ wsUrl: "ws://never", selfId: "" });
    vi.spyOn(_internals, "sleep").mockResolvedValue(undefined);

    const rtmPromise = tailRTMImpl("xoxc-fake", "xoxd-cookie", "C00000001", {}, new Set(), new Map());
    // Every attempt makes a socket of its own; each one has to fail.
    for (let i = 0; i < 3; i++) {
      await waitUntil(() => made.length > i);
      made[i]!.simulateError();
      await new Promise((r) => setTimeout(r, 0));
    }
    await rtmPromise;

    expect(errMessages.join("")).toContain("the socket could not be opened");
  });

  test("a stream that opened and then dropped is reported as a dropped connection", async () => {
    const [WS, getInstance] = makeWsClass();
    vi.spyOn(_internals, "getWebSocket").mockReturnValue(WS as never);
    vi.spyOn(_internals, "clientBoot").mockResolvedValue({ wsUrl: "ws://drop", selfId: "" });
    vi.spyOn(_internals, "sleep").mockResolvedValue(undefined);

    const rtmPromise = tailRTMImpl("xoxc-fake", "xoxd-cookie", "C00000001", {}, new Set(), new Map());
    for (let i = 0; i < 3; i++) {
      await waitForWs(getInstance);
      getInstance()!.close();
      await new Promise((r) => setTimeout(r, 0));
    }
    await rtmPromise;

    const said = errMessages.join("");
    expect(said).toContain("RTM attempt 1/3 failed: the connection closed");
  });

  test("no WebSocket support is a reason, not a silence", async () => {
    vi.spyOn(_internals, "getWebSocket").mockReturnValue(undefined);
    const bootSpy = vi.spyOn(_internals, "clientBoot");

    const outcome = await tailRTMImpl("xoxc-fake", "xoxd-cookie", "C00000001", {}, new Set(), new Map());

    expect(errMessages.join("")).toContain("no WebSocket support");
    expect(bootSpy).not.toHaveBeenCalled();
    expect(outcome.connected).toBe(false);
    expect(outcome.error).toContain("WebSocket");
  });

  test("onLive fires once the socket is open", async () => {
    const [WS, getInstance] = makeWsClass();
    vi.spyOn(_internals, "getWebSocket").mockReturnValue(WS as never);
    vi.spyOn(_internals, "clientBoot").mockResolvedValue({ wsUrl: "ws://live", selfId: "" });
    vi.spyOn(_internals, "sleep").mockResolvedValue(undefined);
    let live = 0;

    const rtmPromise = tailRTMImpl(
      "xoxc-fake", "xoxd-cookie", "C00000001",
      { onLive: () => { live++; } },
      new Set(), new Map(),
    );
    await waitForWs(getInstance);
    expect(live).toBe(1);
    // Every attempt opens a socket of its own; close them all so the loop ends.
    for (let i = 0; i < 3; i++) {
      getInstance()!.close();
      await new Promise((r) => setTimeout(r, 0));
      await waitForWs(getInstance);
    }
    await rtmPromise;
  });
});

describe("rtmBackoffMs", () => {
  test("the retries wait longer each time (φ backoff), not a flat delay", async () => {
    const { phiDelay } = await import("../ts/stream.ts");
    // The first wait is the flat 2 s the RTM used before; the next one grows.
    expect(phiDelay(1, 2000, 30_000)).toBe(2000);
    expect(phiDelay(2, 2000, 30_000)).toBe(3236);
    expect(phiDelay(30, 2000, 30_000)).toBe(30_000);
  });
});
