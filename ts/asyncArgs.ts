/** Remove queue options while preserving the command's end-of-options boundary. */
export function asyncCommandArgs(args: string[]): { enabled: boolean; args: string[]; callback: string | null } {
  const forwarded: string[] = [];
  let enabled = false;
  let help = false;
  let callback: string | null = null;
  for (let i = 0; i < args.length; i++) {
    const arg = args[i]!;
    if (arg === "--") { forwarded.push(...args.slice(i)); break; }
    if (arg === "--async-callback") {
      if (i + 1 === args.length || args[i + 1] === "--") throw new Error("--async-callback needs a command");
      callback = args[++i]!;
    } else if (arg.startsWith("--async-callback=")) callback = arg.slice("--async-callback=".length);
    else if (arg === "--async") enabled = true;
    else {
      if (arg === "--help" || arg === "-h") help = true;
      forwarded.push(arg);
    }
  }
  return { enabled: enabled && !help, args: forwarded, callback };
}
