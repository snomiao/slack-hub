import { expect, test } from "./harness.ts";
import { terminalOutput } from "./terminal-output.ts";

test("terminal parity treats repeated carriage returns before LF as one", () => {
  expect(terminalOutput("manifest\r\n\r\r\nStep 2\r\r\r\n"))
    .toBe("manifest\r\n\r\nStep 2\r\n");
});

test("terminal parity preserves actual extra blank lines and LF-only output", () => {
  expect(terminalOutput("manifest\r\n\r\n\r\nStep 2\n\n"))
    .toBe("manifest\r\n\r\n\r\nStep 2\n\n");
});

test("terminal parity preserves prompts, cursor control and standalone CR", () => {
  const output = "\x1b[1G\x1b[0JPaste your token: \r\rredraw\r\n";
  expect(terminalOutput(output)).toBe(output);
});
