// The CLI's per-process read cache: one command must not ask Slack the same
// auth.test / conversations.info / users.info twice, and a write starts fresh.
import { describe, test, expect, beforeAll, afterAll } from "./harness.ts";
import { startMock } from "./mock.ts";
import { authScopes, authTest, conversationInfo, enableReadCache, reactionAdd, userName } from "../ts/slack.ts";

const TOKEN = "xoxp-fake";
const prevBase = process.env.SLACK_API_BASE;
let mock: Awaited<ReturnType<typeof startMock>>;

beforeAll(async () => {
  mock = await startMock({
    inline: {
      "auth.test": { ok: true, user_id: "U00000001", user: "alice", team: "Acme", team_id: "T00000001", url: "https://acme.slack.com/" },
      "conversations.info__channel=C00000001": { ok: true, channel: { id: "C00000001", name: "general" } },
      "users.info__user=U00000002": { ok: true, user: { id: "U00000002", name: "bob", profile: { display_name: "bob" } } },
      "reactions.add": { ok: true },
    },
  });
  process.env.SLACK_API_BASE = `${mock.baseUrl}/api`;
});

afterAll(async () => {
  enableReadCache(false);
  if (prevBase === undefined) delete process.env.SLACK_API_BASE;
  else process.env.SLACK_API_BASE = prevBase;
  await mock.stop();
});

const count = (method: string): number => mock.requests.filter((q) => q.method === method).length;

describe("read cache", () => {
  test("off by default: every lookup goes to Slack", async () => {
    enableReadCache(false);
    const before = count("conversations.info");
    await conversationInfo(TOKEN, "C00000001");
    await conversationInfo(TOKEN, "C00000001");
    expect(count("conversations.info") - before).toBe(2);
  });

  test("on: a repeated lookup is asked once, concurrent ones too", async () => {
    enableReadCache();
    const info = count("conversations.info");
    const users = count("users.info");
    await conversationInfo(TOKEN, "C00000001");
    await conversationInfo(TOKEN, "C00000001");
    expect(await Promise.all([userName(TOKEN, "U00000002"), userName(TOKEN, "U00000002")])).toEqual(["bob", "bob"]);
    expect(count("conversations.info") - info).toBe(1);
    expect(count("users.info") - users).toBe(1);
  });

  test("auth.test from the identity check answers a later authTest", async () => {
    enableReadCache();
    const before = count("auth.test");
    expect((await authScopes(TOKEN)).userId).toBe("U00000001");
    expect((await authTest(TOKEN)).teamId).toBe("T00000001");
    expect(count("auth.test") - before).toBe(1);
  });

  test("a write clears it", async () => {
    enableReadCache();
    await conversationInfo(TOKEN, "C00000001");
    const before = count("conversations.info");
    await reactionAdd(TOKEN, "C00000001", "1700000000.000100", "eyes");
    await conversationInfo(TOKEN, "C00000001");
    expect(count("conversations.info") - before).toBe(1);
  });
});


test("cache keys isolate desktop cookies", async () => {
  enableReadCache();
  const before = count("users.info");
  await userName("xoxc-fake", "U00000002", "xoxd-a");
  await userName("xoxc-fake", "U00000002", "xoxd-b");
  expect(count("users.info") - before).toBe(2);
});

test("failed metadata is retried rather than cached", async () => {
  enableReadCache();
  const before = count("users.info");
  await userName(TOKEN, "U00000009");
  await userName(TOKEN, "U00000009");
  expect(count("users.info") - before).toBe(2);
});
