// The Router's intake (worker/src/router/intake.ts): an Events API payload → the message it routes.

import { describe, test, expect } from "./harness.ts";
import { ROOT_PREFIX, intakeOf } from "../worker/src/router/intake.ts";

const TS = "1700000000.000200";
const ROOT = "1700000000.000100";
const auth = [{ is_bot: true, user_id: "U0000BOT1" }];

const cb = (event: Record<string, unknown>, extra: Record<string, unknown> = {}): unknown => ({
  type: "event_callback", team_id: "T00000001", api_app_id: "A00000001", event_id: "Ev00000001", authorizations: auth,
  event: { type: "message", channel: "D00000001", ts: TS, user: "U00000001", text: "hello", ...event }, ...extra,
});

describe("intakeOf", () => {
  test("a person's message: team, channel, ts, sender, text, file names", () => {
    expect(intakeOf(cb({ files: [{ name: "a.txt", url_private: "https://files.example/x" }, { id: "F1" }] }))).toEqual({
      event_id: "Ev00000001",
      message: {
        team: "T00000001", channel: "D00000001", ts: TS, user: "U00000001", human: true, bot: false, self: false, text: "hello", files: ["a.txt"],
      },
    });
  });

  test("a reply keeps thread_ts; a root (thread_ts == ts) does not", () => {
    expect(intakeOf(cb({ thread_ts: ROOT }))?.message?.thread_ts).toBe(ROOT);
    expect(intakeOf(cb({ thread_ts: TS }))?.message).not.toHaveProperty("thread_ts");
  });

  test("bots: bot_id or bot_message is not human; the app's own bot is self", () => {
    expect(intakeOf(cb({ user: undefined, bot_id: "B00000001", subtype: "bot_message" }))?.message).toMatchObject({ user: "B00000001", human: false, bot: true, self: false });
    expect(intakeOf(cb({ bot_id: "B00000001" }))?.message).toMatchObject({ user: "U00000001", human: false, bot: true });
    expect(intakeOf(cb({ user: "U0000BOT1" }))?.message).toMatchObject({ human: false, self: true });
    expect(intakeOf(cb({ user: undefined, bot_profile: { app_id: "A00000001" } }))?.message).toMatchObject({ user: "", human: false, self: true });
  });

  test("an app_mention is a message too", () => {
    expect(intakeOf(cb({ type: "app_mention" }))?.message?.ts).toBe(TS);
  });

  test("housekeeping, hidden and odd events carry no message, but still count as the app's sign of life", () => {
    for (const e of [{ subtype: "message_changed" }, { subtype: "channel_join" }, { subtype: "message_replied" }, { hidden: true }, { ts: "123.4" }, { channel: "x" }, { type: "reaction_added" }]) {
      expect(intakeOf(cb(e))).toEqual({ event_id: "Ev00000001" });
    }
    expect(intakeOf(cb({}, { event_id: undefined }))).toMatchObject({ message: { ts: TS } });
  });

  test("not an event callback, or another team when a team is set: nothing", () => {
    expect(intakeOf({ type: "url_verification", challenge: "x" })).toBeNull();
    expect(intakeOf(null)).toBeNull();
    expect(intakeOf({ type: "event_callback" })).toBeNull();
    expect(intakeOf(cb({}), "T00000002")).toBeNull();
    expect(intakeOf(cb({}), "T00000001")?.message).toBeDefined();
    expect(intakeOf(cb({}, { team_id: undefined }))?.message?.team).toBe("-");
  });

  test("a thread root's [lane] prefix", () => {
    expect(intakeOf(cb({ text: "[alpha] nightly" }))?.message?.root).toBe("alpha");
    expect(intakeOf(cb({ text: "[alpha] reply", thread_ts: ROOT }))?.message?.root).toBeUndefined();
    const lane = (t: string): string | undefined => ROOT_PREFIX.exec(t)?.[1];
    expect(lane(":robot_face: *[alpha]* report")).toBe("alpha");
    expect(lane("*[beta-2] x")).toBe("beta-2");
    expect(lane("[gamma@host-1] x")).toBe("gamma");
    expect(lane("note [alpha]")).toBeUndefined();
    expect(lane("[Alpha] x")).toBeUndefined();
    expect(lane("[-x] x")).toBeUndefined();
  });
});
