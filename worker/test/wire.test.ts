// The golden link frames both tiers test, checked inside workerd (the runtime the Router verifies signatures in).
import { describe, expect, test } from "vitest";
import golden from "./fixtures/link-frames.json";
import { checkT1Frame, checkT2Frame, linkSigningInput, verifyLinkSignature } from "../src/router/wire.ts";

describe("aip/1 link golden frames (workerd)", () => {
  for (const [side, check] of [["t1", checkT1Frame], ["t2", checkT2Frame]] as const) {
    test(`${side}: every valid frame passes, every invalid one fails naming its field`, () => {
      for (const f of golden[side].valid) expect([f.op, check(f)]).toEqual([f.op, []]);
      for (const { frame, error } of golden[side].invalid) {
        const errs = check(frame);
        expect(errs.length).toBeGreaterThan(0);
        expect(errs.join("; ")).toContain(error);
      }
    });
  }

  test("the signing vector verifies with crypto.subtle Ed25519; a tampered input does not", async () => {
    const s = golden.signing;
    expect(linkSigningInput(s.machine, s.nonce)).toBe(s.input);
    expect(await verifyLinkSignature(s.pubkey, s.machine, s.nonce, s.sig)).toBe(true);
    expect(await verifyLinkSignature(s.pubkey, s.machine, `${s.nonce}A`, s.sig)).toBe(false);
    expect(await verifyLinkSignature(s.pubkey, "m2", s.nonce, s.sig)).toBe(false);
  });
});
