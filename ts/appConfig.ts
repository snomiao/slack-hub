// App configuration tokens: one refresh token per workspace that manages every
// app there (apps.manifest.*), from api.slack.com/apps -> "Your App
// Configuration Tokens". Slack hands out a pair: an access token
// (xoxe.xoxp-…, lives 12 hours) and a refresh token (xoxe-…). Each
// tooling.tokens.rotate call returns a NEW pair and the old refresh token
// stops working, so the new one is written to disk (0600, atomic rename)
// before the access token is used for anything.
//
// Secrets enter through stdin or an environment variable only — never argv —
// and nothing here prints them.

import { closeSync, existsSync, fsyncSync, mkdirSync, openSync, readFileSync, renameSync, rmSync, statSync, writeSync, chmodSync } from "node:fs";
import { homedir } from "node:os";
import { dirname, join } from "node:path";
import { fetchOrSay, jsonOrSay, RateLimitError, withRateLimitWait } from "./slack.ts";

export type ConfigTokenEntry = {
  teamId: string;
  userId?: string;
  refreshToken: string;
  accessToken?: string;
  /** Unix seconds when accessToken expires. */
  expiresAt?: number;
  rotatedAt?: number;
};

export type ConfigTokenStore = {
  default?: string;
  teams: Record<string, ConfigTokenEntry>;
};

/** Environment variables read by this module (names only; values are secrets). */
export const ENV_REFRESH = "SLACK_APP_CONFIG_REFRESH_TOKEN";
export const ENV_ACCESS = "SLACK_APP_CONFIG_TOKEN";
export const ENV_STORE = "SLACK_APP_CONFIG_FILE";

/** Store key for a pair whose workspace Slack did not name. */
export const UNKNOWN_TEAM = "unknown";

/** Rotate when the access token has less than this many seconds left. */
const REFRESH_MARGIN_SEC = 5 * 60;

export function storePath(env: NodeJS.ProcessEnv = process.env): string {
  if (env[ENV_STORE]) return env[ENV_STORE]!;
  return join(env.HOME || homedir(), ".config", "slack-cli", "app-config-tokens.json");
}

export function loadStore(path = storePath()): ConfigTokenStore {
  if (!existsSync(path)) return { teams: {} };
  const parsed = JSON.parse(readFileSync(path, "utf8")) as Partial<ConfigTokenStore>;
  return { ...(parsed.default ? { default: parsed.default } : {}), teams: parsed.teams ?? {} };
}

/** Write the store so that a crash leaves either the old file or the new one,
 *  never a half-written file: write a 0600 temp file, fsync it, rename it over. */
export function saveStore(store: ConfigTokenStore, path = storePath()): void {
  mkdirSync(dirname(path), { recursive: true, mode: 0o700 });
  const tmp = `${path}.${process.pid}.tmp`;
  const fd = openSync(tmp, "w", 0o600);
  try {
    writeSync(fd, JSON.stringify(store, null, 2) + "\n");
    fsyncSync(fd);
  } finally {
    closeSync(fd);
  }
  if (process.platform !== "win32") chmodSync(tmp, 0o600);
  renameSync(tmp, path);
  if (process.platform !== "win32") {
    try {
      const dfd = openSync(dirname(path), "r");
      try { fsyncSync(dfd); } finally { closeSync(dfd); }
    } catch { /* directory fsync is best effort */ }
  }
}

/** Serialize rotations across processes: two concurrent rotations with the
 *  same refresh token would leave one of them holding a dead token. */
export async function withStoreLock<T>(path: string, fn: () => Promise<T>, timeoutMs = 180_000, staleMs = 600_000): Promise<T> {
  const lock = `${path}.lock`;
  mkdirSync(dirname(path), { recursive: true, mode: 0o700 });
  const start = Date.now();
  for (;;) {
    try {
      closeSync(openSync(lock, "wx", 0o600));
      break;
    } catch (e) {
      if ((e as NodeJS.ErrnoException).code !== "EEXIST") throw e;
      // A lock this old belongs to a process that died (a rotation, rate-limit
      // waits included, takes far less).
      try {
        if (Date.now() - statSync(lock).mtimeMs > staleMs) { rmSync(lock, { force: true }); continue; }
      } catch { continue; }
      if (Date.now() - start > timeoutMs) throw new Error(`Timed out waiting for ${lock}`);
      await new Promise((r) => setTimeout(r, 100));
    }
  }
  try {
    return await fn();
  } finally {
    rmSync(lock, { force: true });
  }
}

export function isRefreshToken(t: string): boolean {
  return t.startsWith("xoxe-");
}
export function isAccessToken(t: string): boolean {
  return /^xoxe\.xox[pb]-/.test(t);
}

type Fetch = typeof fetch;

function apiBase(env: NodeJS.ProcessEnv = process.env): string {
  return (env.SLACK_API_BASE ?? "https://slack.com/api").replace(/\/$/, "");
}

async function postForm(method: string, form: Record<string, string>, token: string | undefined, fetchImpl: Fetch): Promise<Record<string, unknown>> {
  return withRateLimitWait(async () => {
    const headers: Record<string, string> = { "Content-Type": "application/x-www-form-urlencoded; charset=utf-8" };
    if (token) headers.Authorization = `Bearer ${token}`;
    const url = `${apiBase()}/${method}`;
    const init = { method: "POST", headers, body: new URLSearchParams(form).toString() };
    const res = fetchImpl === fetch ? await fetchOrSay(method, url, init) : await fetchImpl(url, init);
    if (res.status === 429) {
      const ra = parseInt(res.headers.get("retry-after") ?? "60", 10);
      throw new RateLimitError(isNaN(ra) ? 60 : ra, method);
    }
    const body = (await jsonOrSay(method, res)) as Record<string, unknown>;
    if (body.ok !== true) {
      const err = String(body.error ?? "unknown");
      const detail = Array.isArray(body.errors) && body.errors.length
        ? "\n" + (body.errors as Array<{ message?: string; pointer?: string }>).map((e) => `  ${e.pointer ?? ""} ${e.message ?? ""}`.trimEnd()).join("\n")
        : "";
      throw new Error(`Slack error on ${method}: ${err}${detail}`);
    }
    return body;
  });
}

/** Exchange a refresh token for a new pair (tooling.tokens.rotate). */
export async function rotateRefreshToken(refreshToken: string, fetchImpl: Fetch = fetch): Promise<ConfigTokenEntry> {
  const body = await postForm("tooling.tokens.rotate", { refresh_token: refreshToken }, undefined, fetchImpl);
  const token = String(body.token ?? "");
  const refresh = String(body.refresh_token ?? "");
  if (!token || !refresh) throw new Error("Slack error on tooling.tokens.rotate: the answer has no token pair");
  return {
    teamId: String(body.team_id ?? ""),
    ...(body.user_id ? { userId: String(body.user_id) } : {}),
    refreshToken: refresh,
    accessToken: token,
    ...(typeof body.exp === "number" ? { expiresAt: body.exp } : {}),
    rotatedAt: typeof body.iat === "number" ? body.iat : Math.floor(Date.now() / 1000),
  };
}

/** Rotate `refreshToken` and store the new pair for its team. The write
 *  happens before anything else uses the new pair: the old refresh token is
 *  already dead, so losing the new one would mean minting a token by hand. */
export async function addRefreshToken(refreshToken: string, opts: { path?: string; fetchImpl?: Fetch; makeDefault?: boolean } = {}): Promise<ConfigTokenEntry> {
  if (!isRefreshToken(refreshToken)) throw new Error("That is not an app configuration refresh token (expected xoxe-…)");
  const path = opts.path ?? storePath();
  return withStoreLock(path, async () => {
    const entry = await rotateRefreshToken(refreshToken, opts.fetchImpl);
    // The old refresh token is dead now: store the new pair before anything
    // can fail, under a placeholder key if Slack did not name the workspace.
    const key = entry.teamId || UNKNOWN_TEAM;
    const store = loadStore(path);
    store.teams[key] = { ...entry, teamId: key };
    if (opts.makeDefault || !store.default) store.default = key;
    saveStore(store, path);
    if (!entry.teamId) throw new Error(`tooling.tokens.rotate did not name the workspace; the new pair is stored as team ${UNKNOWN_TEAM}`);
    return entry;
  });
}

function pickTeam(store: ConfigTokenStore, team?: string): ConfigTokenEntry {
  const ids = Object.keys(store.teams);
  const id = team ?? store.default ?? (ids.length === 1 ? ids[0] : undefined);
  if (!id) {
    throw new Error(ids.length
      ? `Several workspaces have config tokens (${ids.join(", ")}): pass --team`
      : `No app configuration token. Add one: slack app token set  (reads the xoxe- refresh token from stdin or $${ENV_REFRESH})`);
  }
  const e = store.teams[id];
  if (!e) throw new Error(`No app configuration token for team ${id}`);
  return e;
}

/** A usable access token: $SLACK_APP_CONFIG_TOKEN as given, else the stored
 *  one, rotated first when it is missing or has under 5 minutes left. */
export async function configAccessToken(opts: { team?: string; path?: string; fetchImpl?: Fetch; force?: boolean; now?: () => number; env?: NodeJS.ProcessEnv } = {}): Promise<{ token: string; teamId?: string; rotated: boolean }> {
  const env = opts.env ?? process.env;
  if (!opts.force && env[ENV_ACCESS]) return { token: env[ENV_ACCESS]!, rotated: false };
  const path = opts.path ?? storePath(env);
  const now = opts.now ?? (() => Math.floor(Date.now() / 1000));
  const fresh = (e: ConfigTokenEntry) => !opts.force && e.accessToken && (e.expiresAt ?? 0) - now() > REFRESH_MARGIN_SEC;
  const current = pickTeam(loadStore(path), opts.team);
  if (fresh(current)) return { token: current.accessToken!, teamId: current.teamId, rotated: false };
  return withStoreLock(path, async () => {
    // Another process may have rotated while this one waited for the lock.
    const store = loadStore(path);
    const e = pickTeam(store, opts.team);
    if (fresh(e)) return { token: e.accessToken!, teamId: e.teamId, rotated: false };
    const next = await rotateRefreshToken(e.refreshToken, opts.fetchImpl);
    store.teams[e.teamId] = { ...next, teamId: next.teamId || e.teamId };
    saveStore(store, path);
    return { token: next.accessToken!, teamId: e.teamId, rotated: true };
  });
}

/** What `slack app token status` shows: no secrets. */
export function describeStore(store: ConfigTokenStore, now = Math.floor(Date.now() / 1000)): string[] {
  const ids = Object.keys(store.teams);
  if (!ids.length) return ["No app configuration tokens."];
  return ids.map((id) => {
    const e = store.teams[id]!;
    const left = e.expiresAt ? e.expiresAt - now : undefined;
    const access = !e.accessToken ? "no access token"
      : left === undefined ? "access token (expiry unknown)"
      : left > 0 ? `access token valid ${Math.floor(left / 3600)}h${String(Math.floor((left % 3600) / 60)).padStart(2, "0")}m`
      : "access token expired (rotates on next use)";
    const when = e.rotatedAt ? `, rotated ${new Date(e.rotatedAt * 1000).toISOString()}` : "";
    return `${id}${store.default === id ? " (default)" : ""}${e.userId ? ` by ${e.userId}` : ""}: ${access}${when}`;
  });
}

export async function removeTeam(team: string, path = storePath()): Promise<boolean> {
  return withStoreLock(path, async () => {
    const store = loadStore(path);
    if (!store.teams[team]) return false;
    delete store.teams[team];
    if (store.default === team) {
      const rest = Object.keys(store.teams);
      if (rest.length) store.default = rest[0]!; else delete store.default;
    }
    saveStore(store, path);
    return true;
  });
}

// --- apps.manifest.* ------------------------------------------------------

export async function manifestExport(token: string, appId: string, fetchImpl: Fetch = fetch): Promise<unknown> {
  const body = await postForm("apps.manifest.export", { app_id: appId }, token, fetchImpl);
  return body.manifest;
}

export async function manifestValidate(token: string, manifest: unknown, appId?: string, fetchImpl: Fetch = fetch): Promise<void> {
  await postForm("apps.manifest.validate", { manifest: JSON.stringify(manifest), ...(appId ? { app_id: appId } : {}) }, token, fetchImpl);
}

export async function manifestUpdate(token: string, appId: string, manifest: unknown, fetchImpl: Fetch = fetch): Promise<{ permissionsUpdated: boolean }> {
  const body = await postForm("apps.manifest.update", { app_id: appId, manifest: JSON.stringify(manifest) }, token, fetchImpl);
  return { permissionsUpdated: body.permissions_updated === true };
}

export async function manifestCreate(token: string, manifest: unknown, fetchImpl: Fetch = fetch): Promise<Record<string, unknown>> {
  const body = await postForm("apps.manifest.create", { manifest: JSON.stringify(manifest) }, token, fetchImpl);
  // credentials carry the client secret and signing secret: the caller decides
  // where they go; never print them by default.
  return body;
}

/** A manifest read from a file or stdin: a JSON object. */
export function parseManifest(text: string): unknown {
  try {
    const v = JSON.parse(text);
    if (!v || typeof v !== "object" || Array.isArray(v)) throw new Error("not an object");
    return v;
  } catch (e) {
    throw new Error(`The manifest must be a JSON object (${(e as Error).message})`);
  }
}
