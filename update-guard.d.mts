// Types for update-guard.mjs: updates.mjs's own.
import type { onStart, upgrade } from "./updates.mjs";

export const guardedOnStart: typeof onStart;
export const guardedUpgrade: typeof upgrade;
