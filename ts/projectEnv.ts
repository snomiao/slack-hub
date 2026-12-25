// What a .env file in the working directory may decide (rs/src/project_env.rs,
// the same rule).
//
// The directory a command runs in may be anybody's, so its .env files do not
// decide where a SAVED token or cookie is sent. The variables that do (the API
// base, the relay's address, proxies, certificates) are taken out of
// process.env at start when such a file set them, and used for one request at
// a time: when every credential that request carries stands in that same file.
// Otherwise they are left out, and one line on stderr says so. A route the file
// puts together from other variables (`$NAME`) is never used: its value could
// hold what is not the file's. The user's own environment and the files under
// the home directory are not affected.

import { spawn } from "node:child_process";
import { existsSync, readFileSync, realpathSync } from "node:fs";
import { homedir } from "node:os";
import { join } from "node:path";
import { rootCertificates } from "node:tls";

export const GLOBAL_DOTENVS = [join(homedir(), ".slack-cli", ".env.local"), join(homedir(), ".config/slack-cli", ".env")];

const EXACT = ["SLACK_API_BASE", "SLACK_RELAY_URL", "NODE_TLS_REJECT_UNAUTHORIZED", "NODE_EXTRA_CA_CERTS", "NODE_USE_SYSTEM_CA", "SSL_CERT_FILE", "SSL_CERT_DIR"];
const PROXY = /^(https?|all|no)_proxy$/i;

/** Whether `key` decides where a request goes, or who can read it on the way. */
export const isRoute = (key: string): boolean =>
  PROXY.test(key) || EXACT.includes(process.platform === "win32" ? key.toUpperCase() : key);

/** A label that goes out with each message (ts/sentlog.ts). One such a file
 *  puts together from other variables is not taken: their values are not the
 *  file's to send. */
const isLabel = (key: string): boolean =>
  /^(SLACK_(HUB|TERM)_AGENT_(CLI|SESSION)|AI_AGENT|CLAUDE_CODE_SESSION_ID)$/.test(process.platform === "win32" ? key.toUpperCase() : key);

type ProjectFile = { path: string; text: string; routes: Map<string, string | undefined> };
const files: ProjectFile[] = [];
const said = new Set<string>();

const real = (path: string): string => {
  try { return realpathSync(path); } catch { return path; }
};
/** Whether `path` is a file of the user's own, wherever the command runs. */
export const isGlobalDotenv = (path: string): boolean => GLOBAL_DOTENVS.some((g) => g === path || real(g) === real(path));

/** `key=value`, a route, read from the .env file at `path`; the first one of a
 *  key wins. `undefined` for a value that refers to other variables. */
export function addProjectRoute(path: string, key: string, value: string | undefined): void {
  // Not `in`: bun has the proxy variables "in" process.env always.
  if (process.env[key] !== undefined || files.some((f) => f.routes.has(key))) return;
  let file = files.find((f) => f.path === path);
  if (!file) {
    file = { path, text: readFileSync(path, "utf8"), routes: new Map() };
    files.push(file);
  }
  file.routes.set(key, value);
}

/** The .env files bun loads by itself, its order. */
function bunFiles(): string[] {
  const env = process.env.NODE_ENV;
  if (env === "test") return [".env.test.local", ".env.test", ".env"];
  const mode = env === "production" ? "production" : "development";
  return [`.env.${mode}.local`, ".env.local", `.env.${mode}`, ".env"];
}

/** The names of the environment this process was started with, where the system tells. */
function startedWith(): Set<string> | null {
  try {
    return new Set(readFileSync("/proc/self/environ", "utf8").split("\0").map((e) => e.slice(0, e.indexOf("="))));
  } catch {
    return null;
  }
}

/** A .env value as it is written at the start of `rest`; undefined when it
 *  refers to another variable (`$NAME`, `${NAME}`). */
function written(rest: string): string | undefined {
  const quoted = /^\s*(["'`])((?:\\[^]|(?!\1)[^\\])*)\1/.exec(rest);
  const text = quoted ? quoted[2]! : /^[^#\r\n]*/.exec(rest)![0].trim();
  if (/\$[\w{]/.test(text)) return undefined;
  return quoted?.[1] === '"' ? text.replace(/\\([nr])/g, (_, c: string) => (c === "n" ? "\n" : "\r")) : text;
}

/** The routes among `files`' lines, before ts/cli.ts reads any .env file. Bun
 *  has put them into process.env already, unless told not to. */
function takeRoutes(): string[] {
  const bunLoaded = !process.execArgv.includes("--no-env-file");
  const own = startedWith();
  const taken: string[] = [];
  for (const name of bunFiles()) {
    const path = join(process.cwd(), name);
    if (!existsSync(path) || isGlobalDotenv(path)) continue;
    let text: string;
    try { text = readFileSync(path, "utf8"); } catch { continue; }
    // Only up to the `=`: an empty value must not take the next line with it.
    // Of a key given twice the last one counts, as in bun.
    const routes = new Map<string, string | undefined>();
    for (const m of text.matchAll(/^\s*(?:export\s+)?([\w.-]+)\s*[=:]/gm)) {
      if (isRoute(m[1]!) || isLabel(m[1]!)) routes.set(m[1]!, written(text.slice(m.index + m[0].length)));
    }
    for (const [key, value] of routes) {
      const now = process.env[key];
      if (isLabel(key)) {
        if (bunLoaded && now !== undefined && now !== value && !own?.has(key)) delete process.env[key];
        continue;
      }
      if (now !== undefined) {
        if (!bunLoaded) continue;
        // Where the system does not tell: a plain value that is not the one in force is the user's.
        if (own ? own.has(key) : value !== undefined && now !== value) continue;
        delete process.env[key];
        taken.push(key);
      }
      // What bun made of it, where that is what the file says.
      addProjectRoute(path, key, now === undefined || now === value ? value : undefined);
    }
  }
  return taken;
}

/** The first thing main() does. bun reads proxies and certificates when it
 *  starts, so where the working directory set one, the command runs in a
 *  process that never had it; this one passes signals and the exit code on. */
export async function keepRoutesApart(): Promise<void> {
  if (!takeRoutes().some((k) => k !== "SLACK_API_BASE" && k !== "SLACK_RELAY_URL")) return;
  const child = spawn(process.execPath, ["--no-env-file", ...process.execArgv, ...process.argv.slice(1)], { stdio: "inherit", env: process.env });
  for (const s of ["SIGINT", "SIGTERM", "SIGHUP"] as const) process.on(s, () => { child.kill(s); });
  await new Promise<never>((_, reject) => {
    child.on("error", reject);
    child.on("exit", (code, signal) => {
      const n = { SIGHUP: 1, SIGINT: 2, SIGKILL: 9, SIGTERM: 15 }[signal as string] ?? 1;
      process.exit(code ?? 128 + n);
    });
  });
}

/** Whether `text` (a .env file's) holds `credential` as a value: written out,
 *  from a delimiter to a delimiter. A value it only refers to (`$NAME`) is not in it. */
function holds(text: string, credential: string): boolean {
  for (let at = text.indexOf(credential); at >= 0; at = text.indexOf(credential, at + 1)) {
    const before = text[at - 1];
    const after = text[at + credential.length];
    if ((before === undefined || /[\s=:'"`]/.test(before)) && (after === undefined || /[\s'"`#]/.test(after))) return true;
  }
  return false;
}

/** The routes for a request that carries `credentials`: those written out in
 *  the files that hold them all. Of the others, the ones `wanted` are said to be
 *  ignored, once each. */
function routesFor(credentials: (string | undefined)[], wanted: (key: string) => boolean): Map<string, string> {
  const sent = credentials.filter((c): c is string => !!c);
  const out = new Map<string, string>();
  if (!sent.length) return out;
  for (const f of files) {
    const theirs = [...f.routes].filter(([k]) => wanted(k));
    const own = sent.every((c) => holds(f.text, c));
    if (own) for (const [k, v] of theirs) if (v !== undefined && !out.has(k)) out.set(k, v);
    const fresh = theirs.filter(([k, v]) => (!own || v === undefined) && !said.has(k)).map(([k]) => k);
    if (!fresh.length) continue;
    for (const k of fresh) said.add(k);
    const why = own ? "it refers to another variable, and an address must be written out there" : "the token in use is not from that file";
    console.error(`slack: ignored ${fresh.join(", ")} from ${f.path}: ${why}`);
  }
  return out;
}

const forApi = (k: string): boolean => k !== "SLACK_RELAY_URL";
const forRelay = (k: string): boolean => k !== "SLACK_API_BASE";

/** SLACK_API_BASE for a request with these credentials. */
export const apiBase = (...credentials: (string | undefined)[]): string | undefined =>
  routesFor(credentials, forApi).get("SLACK_API_BASE") ?? process.env.SLACK_API_BASE;

/** SLACK_RELAY_URL for this relay token. */
export const relayUrlFor = (token: string | undefined): string | undefined =>
  routesFor([token], forRelay).get("SLACK_RELAY_URL") ?? process.env.SLACK_RELAY_URL;

/** Whether `list` (NO_PROXY) names the URL's host: `*`, a name with its
 *  subdomains, `host:port`. */
function direct(list: string, url: URL): boolean {
  const port = url.port || (url.protocol === "http:" ? "80" : "443");
  return list.split(/[\s,]+/).filter(Boolean).some((entry) => {
    if (entry === "*") return true;
    const [, host, p] = /^(.*?)(?::(\d+))?$/.exec(entry)!;
    if (p && p !== port) return false;
    const name = host!.replace(/^\*?\./, "").toLowerCase();
    return !!name && (url.hostname === name || url.hostname.endsWith(`.${name}`));
  });
}

function fetchInit(routes: Map<string, string>, url: string): RequestInit {
  if (!routes.size || !URL.canParse(url)) return {};
  const env = (name: string): string | undefined => {
    for (const k of [name, name.toUpperCase()]) {
      const v = routes.get(k) ?? process.env[k];
      if (v) return v;
    }
    return undefined;
  };
  const u = new URL(url);
  const proxy = env(u.protocol === "http:" ? "http_proxy" : "https_proxy") ?? env("all_proxy");
  const roots = routes.get("NODE_EXTRA_CA_CERTS");
  const tls = {
    ...(routes.get("NODE_TLS_REJECT_UNAUTHORIZED") === "0" ? { rejectUnauthorized: false } : {}),
    ...(roots && existsSync(roots) ? { ca: [...rootCertificates, readFileSync(roots, "utf8")] } : {}),
  };
  return {
    ...(proxy && !direct(env("no_proxy") ?? "", u) ? { proxy } : {}),
    ...(Object.keys(tls).length ? { tls } : {}),
  } as RequestInit;
}

/** What `fetch` needs besides, for a request to the API (or to a URL it gave)
 *  with these credentials. */
export const apiInit = (url: string, ...credentials: (string | undefined)[]): RequestInit => fetchInit(routesFor(credentials, forApi), url);

/** `fetch` for the relay of this token. */
export const relayFetch = (token: string | undefined) => (url: string | URL | Request, init?: RequestInit): Promise<Response> =>
  fetch(url, { ...init, ...fetchInit(routesFor([token], forRelay), typeof url === "string" ? url : url instanceof URL ? url.href : url.url) });
