// The bindings the worker suite sees (cloudflare:test / cloudflare:workers `env`): the Worker's own Env.
// A module with `declare global`: an interface cannot extend an import("…") type, and skipLibCheck would hide that
// error in a .d.ts, silently dropping the augmentation.
import type { Env as WorkerEnv } from "../src/index.ts";

declare global {
  namespace Cloudflare {
    interface Env extends WorkerEnv {}
  }
}
