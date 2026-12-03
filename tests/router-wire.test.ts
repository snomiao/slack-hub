// The aip/1 machine link frames (worker/src/router/wire.ts) against the golden file both tiers test: every valid frame
// passes, every invalid one fails naming its field, and the challenge signature vector verifies.

import { describe, test, expect } from "./harness.ts";
import golden from "../worker/test/fixtures/link-frames.json" with { type: "json" };
import {
  PUBKEY, checkT1Frame, checkT2Frame, fromBase64url, linkSigningInput, newNonce, toBase64url, verifyLinkSignature,
} from "../worker/src/router/wire.ts";

describe("aip/1 link golden frames", () => {
  for (const [side, check] of [["t1", checkT1Frame], ["t2", checkT2Frame]] as const) {
    test(`${side}: every valid frame passes`, () => {
      expect(golden[side].valid.length).toBeGreaterThan(5);
      for (const f of golden[side].valid) expect([f.op, check(f)]).toEqual([f.op, []]);
    });
    test(`${side}: every invalid frame fails, naming the field`, () => {
      for (const { frame, error } of golden[side].invalid) {
        const errs = check(frame);
        expect(errs.length).toBeGreaterThan(0);
        expect(errs.join("; ")).toContain(error);
      }
    });
  }
  test("a frame of the other direction, or not an object, is refused", () => {
    expect(checkT2Frame({ v: 1, op: "welcome" })[0]).toContain("frame.op");
    expect(checkT1Frame([])).toEqual(["frame: not an object"]);
  });
});

describe("the challenge signature", () => {
  const s = golden.signing;

  test("Ed25519 over 'aip/1 link\\n<machine>\\n<nonce>' verifies with the raw public key", async () => {
    expect(linkSigningInput(s.machine, s.nonce)).toBe(s.input);
    expect(PUBKEY.test(s.pubkey)).toBe(true);
    expect(await verifyLinkSignature(s.pubkey, s.machine, s.nonce, s.sig)).toBe(true);
  });

  test("a tampered input, another machine or a mangled key or signature does not", async () => {
    expect(await verifyLinkSignature(s.pubkey, s.machine, `${s.nonce}x`, s.sig)).toBe(false);
    expect(await verifyLinkSignature(s.pubkey, "m2", s.nonce, s.sig)).toBe(false);
    const flipped = `${s.sig.slice(0, 10)}${s.sig[10] === "A" ? "B" : "A"}${s.sig.slice(11)}`;
    expect(await verifyLinkSignature(s.pubkey, s.machine, s.nonce, flipped)).toBe(false);
    expect(await verifyLinkSignature(s.pubkey, s.machine, s.nonce, "not base64url!")).toBe(false);
    expect(await verifyLinkSignature(s.pubkey.slice(1), s.machine, s.nonce, s.sig)).toBe(false);
    expect(await verifyLinkSignature(s.sig, s.machine, s.nonce, s.sig)).toBe(false);
  });

  test("Ed25519 is deterministic: the test key's seed signs the same bytes", async () => {
    const key = await crypto.subtle.importKey("jwk", { kty: "OKP", crv: "Ed25519", d: s.seed, x: s.pubkey }, { name: "Ed25519" }, false, ["sign"]);
    const sig = await crypto.subtle.sign({ name: "Ed25519" }, key, new TextEncoder().encode(s.input));
    expect(toBase64url(new Uint8Array(sig))).toBe(s.sig);
  });

  test("base64url helpers and nonces", () => {
    const bytes = Uint8Array.from([0, 1, 250, 251, 252, 253, 254, 255]);
    expect(toBase64url(bytes)).toBe("AAH6-_z9_v8");
    expect([...fromBase64url("AAH6-_z9_v8")!]).toEqual([...bytes]);
    expect(fromBase64url("AAH6-_z9_v8=")?.length).toBe(8);
    expect(fromBase64url("a+b/")).toBeNull();
    expect(fromBase64url("abcde")).toBeNull();
    const n = newNonce();
    expect(n).toMatch(/^[A-Za-z0-9_-]{43}$/);
    expect(fromBase64url(n)?.length).toBe(32);
    expect(newNonce()).not.toBe(n);
  });
});
