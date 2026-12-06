// The units a large canvas's facts name, handed from the worker to the page.
//
// A large canvas's facts are worked out in a worker's own evaluator (compiler.ts's requestFacts),
// from the canvas and the units the page sent with it. The units made there (the flow's, each
// handler's, what they are made of) are what a deploy, a replay of the draft and a request tried
// in the browser then read on the page. The page does not make them again (a second of the page
// standing still on a 2,000-node flow, measured 2026-12-06): the worker sends them with the
// facts, and the page puts them in when one is first read (canvasUnits.ts's unitHeld).
//
// Least footprint: only the units the page did not send (it holds those already), their
// preimages end to end in one buffer that is handed over, not copied; put in only if read.
//
// Types only from ./holon, so both sides (and the tests) read this without loading the wasm.

import { closureOf } from "./flowDoc";
import type { ModuleEntry, WUnit } from "./holon";

/** Units on their way to the page: each preimage after its length (4 bytes, little end first),
 *  children before what refers to them; a module of a known engine as its entry. `names`: the
 *  hashes the facts name that these are for, so a reader's hash finds its own bundle and never
 *  has another canvas's put in for it. */
export type CarriedUnits = { bytes: Uint8Array; count: number; names: string[]; modules?: ModuleEntry[] };

/** What reads units out of an evaluator, for {@link unitsToCarry}. */
export type UnitSource = { getUnit: (hash: string) => WUnit; moduleEntry: (hash: string) => ModuleEntry | null | undefined; preimage: (unit: WUnit) => Uint8Array };

/** Every 64-hex hash said anywhere in `facts`: the units its readers may ask for by hash. */
export function hashesIn(facts: unknown): string[] {
  return [...new Set(JSON.stringify(facts ?? null).match(/[0-9a-f]{64}/g) ?? [])];
}

/** The closure of `roots` in `from`, less what the page holds already (`had`: what it sent, whose
 *  closure it holds too), packed to cross. A root that names no unit there is left out. */
export function unitsToCarry(roots: string[], had: ReadonlySet<string>, from: UnitSource): CarriedUnits {
  const known = roots.filter((h) => {
    try {
      from.getUnit(h);
      return true;
    } catch {
      return false;
    }
  });
  const parts: Uint8Array[] = [];
  const modules: ModuleEntry[] = [];
  for (const h of closureOf(known, from.getUnit, had)) {
    const entry = from.moduleEntry(h);
    if (entry) modules.push(entry);
    else parts.push(from.preimage(from.getUnit(h)));
  }
  const bytes = new Uint8Array(parts.reduce((n, p) => n + 4 + p.length, 0));
  const view = new DataView(bytes.buffer);
  let at = 0;
  for (const p of parts) {
    view.setUint32(at, p.length, true);
    bytes.set(p, at + 4);
    at += 4 + p.length;
  }
  return { bytes, count: parts.length, names: known, ...(modules.length > 0 ? { modules } : {}) };
}

/** Each preimage of `carried`, in order, as a view of its bytes (nothing copied). */
export function* preimagesOf(carried: CarriedUnits): Generator<Uint8Array> {
  const { bytes } = carried;
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  for (let at = 0; at + 4 <= bytes.length; ) {
    const n = view.getUint32(at, true);
    yield bytes.subarray(at + 4, at + 4 + n);
    at += 4 + n;
  }
}
