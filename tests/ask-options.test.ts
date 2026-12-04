import { describe, test, expect } from "./harness.ts";
import { askFormatTimeout, askPositionalFlags, parseAskTimeout } from "../ts/ask.ts";

describe("ask flag hygiene", () => {
  test("--choices is an alias for the positional choices, split on |", () => {
    expect(askPositionalFlags(["#c", "q?", "--choices=A|B | C"])).toEqual({ choices: ["A", "B", "C"], rest: ["#c", "q?"] });
    expect(askPositionalFlags(["--choices", "X|Y", "#c", "q?", "Z"])).toEqual({ choices: ["X", "Y"], rest: ["#c", "q?", "Z"] });
    expect(askPositionalFlags(["#c", "q?", "A|B"])).toEqual({ choices: [], rest: ["#c", "q?", "A|B"] });
    expect(askPositionalFlags(["#c", "--", "--choices=A"])).toEqual({ choices: [], rest: ["#c", "--", "--choices=A"] });
  });

  test("--question / --target / a valueless --choices are refused", () => {
    expect(askPositionalFlags(["#c", "--question=hi"])).toHaveProperty("error");
    expect(askPositionalFlags(["--target", "#c"])).toHaveProperty("error");
    expect(askPositionalFlags(["#c", "q?", "--choices"])).toHaveProperty("error");
  });

  test("--timeout takes seconds, durations and forever", () => {
    expect(parseAskTimeout("3600")).toBe(3600);
    expect(parseAskTimeout(0)).toBe(0);
    expect(parseAskTimeout("90s")).toBe(90);
    expect(parseAskTimeout("30m")).toBe(1800);
    expect(parseAskTimeout("2h")).toBe(7200);
    expect(parseAskTimeout("forever")).toBe(Infinity);
    expect(parseAskTimeout("soon")).toBeUndefined();
    expect(parseAskTimeout("-5")).toBeUndefined();
    expect(askFormatTimeout(7200)).toBe("2h");
    expect(askFormatTimeout(90)).toBe("90s");
    expect(askFormatTimeout(Infinity)).toBe("forever");
  });
});

