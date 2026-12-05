/** macOS PTY captures intermittently contain CRCRLF in either runtime.
 * Repeating CR immediately before LF renders identically to one CR: keep
 * that comparison stable without hiding line breaks or cursor movement. */
export const terminalOutput = (text: string): string => text.replace(/\r{2,}\n/g, "\r\n");
