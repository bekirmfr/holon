import { describe, it, expect } from "vitest";
import { closureOf, digest128, documentKey, fromHex, structuralKey, toHex } from "./flowDoc";
import type { WUnit } from "./holon";

const prim = (name: string, params: WUnit["params"] = []): WUnit => ({
  body: { kind: "Primitive", name },
  params,
  inputs: [],
  outputs: [{ name: "out", ty: "Any" }],
});
const comp = (children: string[]): WUnit => ({
  body: { kind: "Composite", children, edges: [] },
  params: [],
  inputs: [],
  outputs: [],
});

describe("closureOf", () => {
  // Regression: a saved flow stored only each composite node's hash. The unit lived only in the
  // in-memory Evaluator, so after a reload project/group/expand/inspect all failed on it.
  it("lists every reachable unit once, children before parents, following fn params", () => {
    const units: Record<string, WUnit> = {
      add: prim("add"),
      double: prim("map", [{ kind: "Frozen", name: "fn", value: "add" }]),
      inner: comp(["add", "add"]),
      outer: comp(["inner", "double"]),
    };
    const order = closureOf(["outer", "inner"], (h) => units[h]);
    expect(new Set(order)).toEqual(new Set(["add", "double", "inner", "outer"]));
    expect(order).toHaveLength(4);
    for (const [parent, child] of [["outer", "inner"], ["outer", "double"], ["inner", "add"], ["double", "add"]]) {
      expect(order.indexOf(child)).toBeLessThan(order.indexOf(parent));
    }
  });

  it("propagates an unresolvable hash rather than silently skipping it", () => {
    expect(() =>
      closureOf(["gone"], () => {
        throw new Error("unresolved: gone");
      }),
    ).toThrow("unresolved");
  });
});

describe("structuralKey", () => {
  // Regression: a projection outlived the canvas it was built from (an edit, or New/Open of
  // another flow), so the deploy panel offered the old hash and clicking deploy shipped it.
  // The projection now records this key and is dropped when the canvas's key moves.
  const node = (id: string, value: string, x = 0) => ({
    id,
    position: { x, y: 0 },
    selected: false,
    data: { name: "const", params: [{ kind: "Frozen", name: "value", value }] },
  });
  const wire = (source: string, target: string) => ({ source, sourceHandle: "out", target, targetHandle: "a" });
  const base = structuralKey([node("c1", "3"), node("c2", "4")], [wire("c1", "c2")]);

  it("ignores layout, selection and ordering", () => {
    const moved = { ...node("c1", "3", 500), selected: true };
    expect(structuralKey([node("c2", "4"), moved], [wire("c1", "c2")])).toBe(base);
  });
  it("changes with a param, a node, or a wire", () => {
    expect(structuralKey([node("c1", "5"), node("c2", "4")], [wire("c1", "c2")])).not.toBe(base);
    expect(structuralKey([node("c1", "3")], [])).not.toBe(base);
    expect(structuralKey([node("c1", "3"), node("c2", "4")], [])).not.toBe(base);
  });
});

describe("documentKey", () => {
  // Backs the unsaved-changes prompt: New/Open used to replace an unsaved canvas silently.
  const node = (x: number, extra: object = {}) => ({
    id: "c1",
    position: { x, y: 0 },
    data: { name: "const" },
    ...extra,
  });
  it("counts a move as unsaved, but not selection or React Flow's measurements", () => {
    const saved = documentKey([node(0)], []);
    expect(documentKey([node(10)], [])).not.toBe(saved);
    expect(documentKey([node(0, { selected: true, dragging: false, measured: { width: 160, height: 80 } })], [])).toBe(
      saved,
    );
  });
});

describe("hex", () => {
  it("round-trips bytes", () => {
    const bytes = new Uint8Array([0, 1, 15, 16, 127, 128, 255]);
    expect(toHex(bytes)).toBe("00010f107f80ff");
    expect(fromHex(toHex(bytes))).toEqual(bytes);
  });
  it("rejects malformed input", () => {
    expect(() => fromHex("abc")).toThrow();
    expect(() => fromHex("zz")).toThrow();
  });
});

// ── digest128 ─────────────────────────────────────────────────────────────────────────────────
// Guards: digest128 is MurmurHash3's x86 128-bit function, as its comment says (and so its
// chance of an accidental clash): a reference written from the function's description, over
// bytes with any seed, gives the published check value (SMHasher's verification: every key of
// 0 to 255 bytes, seeded 256 - length, hashed again whole; 0xB3ECE62A for x86_128), and
// digest128 of a string is that reference over the string's UTF-16 bytes, at every tail length.
// If it fails: the key is not the hash it says it is, and its stated chance of a clash is not
// known.
describe("digest128 is MurmurHash3 x86_128", () => {
  function reference(key: Uint8Array, seed: number): number[] {
    const c1 = 0x239b961b;
    const c2 = 0xab0e9789;
    const c3 = 0x38b34ae5;
    const c4 = 0xa1e38b93;
    const rotl = (x: number, r: number) => (x << r) | (x >>> (32 - r));
    const at = (i: number) => key[i] | (key[i + 1] << 8) | (key[i + 2] << 16) | (key[i + 3] << 24);
    let [h1, h2, h3, h4] = [seed | 0, seed | 0, seed | 0, seed | 0];
    const len = key.length;
    const nblocks = len >>> 4;
    for (let b = 0; b < nblocks; b++) {
      let k1 = at(b * 16);
      let k2 = at(b * 16 + 4);
      let k3 = at(b * 16 + 8);
      let k4 = at(b * 16 + 12);
      k1 = Math.imul(rotl(Math.imul(k1, c1), 15), c2);
      h1 ^= k1;
      h1 = (Math.imul(rotl(h1, 19) + h2, 5) + 0x561ccd1b) | 0;
      k2 = Math.imul(rotl(Math.imul(k2, c2), 16), c3);
      h2 ^= k2;
      h2 = (Math.imul(rotl(h2, 17) + h3, 5) + 0x0bcaa747) | 0;
      k3 = Math.imul(rotl(Math.imul(k3, c3), 17), c4);
      h3 ^= k3;
      h3 = (Math.imul(rotl(h3, 15) + h4, 5) + 0x96cd1c35) | 0;
      k4 = Math.imul(rotl(Math.imul(k4, c4), 18), c1);
      h4 ^= k4;
      h4 = (Math.imul(rotl(h4, 13) + h1, 5) + 0x32ac3b17) | 0;
    }
    const t = nblocks * 16;
    const rest = len & 15;
    const tail = (from: number, to: number) => {
      let k = 0;
      for (let i = Math.min(to, rest) - 1; i >= from; i--) k = (k << 8) | key[t + i];
      return k;
    };
    if (rest > 12) h4 ^= Math.imul(rotl(Math.imul(tail(12, 16), c4), 18), c1);
    if (rest > 8) h3 ^= Math.imul(rotl(Math.imul(tail(8, 12), c3), 17), c4);
    if (rest > 4) h2 ^= Math.imul(rotl(Math.imul(tail(4, 8), c2), 16), c3);
    if (rest > 0) h1 ^= Math.imul(rotl(Math.imul(tail(0, 4), c1), 15), c2);
    h1 ^= len;
    h2 ^= len;
    h3 ^= len;
    h4 ^= len;
    h1 = (h1 + h2 + h3 + h4) | 0;
    h2 = (h2 + h1) | 0;
    h3 = (h3 + h1) | 0;
    h4 = (h4 + h1) | 0;
    const fmix = (h: number) => {
      h ^= h >>> 16;
      h = Math.imul(h, 0x85ebca6b);
      h ^= h >>> 13;
      h = Math.imul(h, 0xc2b2ae35);
      return h ^ (h >>> 16);
    };
    [h1, h2, h3, h4] = [fmix(h1), fmix(h2), fmix(h3), fmix(h4)];
    h1 = (h1 + h2 + h3 + h4) | 0;
    h2 = (h2 + h1) | 0;
    h3 = (h3 + h1) | 0;
    h4 = (h4 + h1) | 0;
    return [h1 >>> 0, h2 >>> 0, h3 >>> 0, h4 >>> 0];
  }
  const bytesOf = (hs: number[]) => hs.flatMap((h) => [h & 255, (h >>> 8) & 255, (h >>> 16) & 255, h >>> 24]);

  it("the reference gives the published check value", () => {
    const hashes: number[] = [];
    const key = Uint8Array.from({ length: 256 }, (_, i) => i);
    for (let i = 0; i < 256; i++) hashes.push(...bytesOf(reference(key.subarray(0, i), 256 - i)));
    expect(reference(Uint8Array.from(hashes), 0)[0]).toBe(0xb3ece62a);
  });

  it("digest128 is the reference over a string's UTF-16 bytes, at every length to 40 code units", () => {
    // Code units below 256 and above (a high byte), so both halves of each word are read.
    const units = Array.from({ length: 40 }, (_, i) => (i % 3 === 0 ? 0x4e00 + i * 37 : 32 + ((i * 53) % 90)));
    for (let n = 0; n <= 40; n++) {
      const s = String.fromCharCode(...units.slice(0, n));
      const bytes = Uint8Array.from(units.slice(0, n).flatMap((u) => [u & 255, u >>> 8]));
      const want = reference(bytes, 0).map((h) => h.toString(16).padStart(8, "0")).join("");
      expect(digest128(s), `${n} code units`).toBe(want);
    }
    expect(digest128("")).toBe("0".repeat(32));
  });
});
