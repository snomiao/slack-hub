import { describe, test, expect } from "./harness.ts";
import { asyncCommandArgs } from "../ts/asyncArgs.ts";
describe("async command boundaries", () => {
  test("keeps workspace, explicit intent and stdin arguments", () => {
    expect(asyncCommandArgs(["send", "#chan", "-", "-w", "acme", "--as-user", "--async"]))
      .toEqual({ enabled: true, args: ["send", "#chan", "-", "-w", "acme", "--as-user"], callback: null });
  });
  test("literal flags after -- stay message text", () => {
    expect(asyncCommandArgs(["send", "#chan", "--", "--async"]).enabled).toBe(false);
    expect(asyncCommandArgs(["send", "#chan", "--async", "--", "--help"]))
      .toEqual({ enabled: true, args: ["send", "#chan", "--", "--help"], callback: null });
  });
  test("callback values are not flags", () => {
    expect(asyncCommandArgs(["sent", "--async-callback", "--async"]).enabled).toBe(false);
    expect(asyncCommandArgs(["sent", "--async", "--async-callback=echo done"]).callback).toBe("echo done");
    expect(() => asyncCommandArgs(["sent", "--async-callback"])).toThrow("needs a command");
  });
  test("help before -- stays synchronous", () => {
    expect(asyncCommandArgs(["send", "--async", "--help"]).enabled).toBe(false);
  });
});
