// Placed nodes as core units: a node's own hash, and staging a unit's closure to holon-server.

import { preimagesOf, type CarriedUnits } from "./carriedUnits";
import { buildPreimage, Evaluator, type WUnit } from "./holon";
import { stageUnit } from "./server";
import type { PrimitiveNodeType } from "./PrimitiveNode";

export function primitiveName(u: WUnit): string | null {
  return u.body.kind === "Primitive" ? u.body.name : null;
}

// A placed node's own hash, for use as a child in project/group: a primitive rebuilt from its
// name and ports (the same primitive always yields the same hash), a template from its params, a
// grouped composite read off its body. holon-author decides it (flow.rs `unit_for`), through the
// Evaluator, which stores it.
export function unitFor(n: PrimitiveNodeType, ev: Evaluator): string {
  return ev.unit_for(n);
}

// Recursively stage a unit's whole closure to holon-server — not just the root. A composite's
// own preimage references its children BY HASH; it never carries their bytes. The local
// Evaluator already has every one of them (that's how the composite got built in the first
// place), so this walks the SAME closure `capabilities()`/`materialize_closure` walk on the
// server side — children, and any `fn` param (a `map`'s higher-order reference; core's own
// `child_refs` counts it as part of the closure too, so skipping it here would under-stage
// exactly the case that exists to not miss) — and pushes whatever the server doesn't have yet.
// `staged` is the caller's own de-dup set: the same child reachable from two different parents
// (an ordinary DAG, not a tree) only needs sending once. Order between siblings doesn't matter —
// `POST /unit` stores whatever bytes it's given with no closure-completeness check of its own
// (that's `/deploy`'s job, downstream) — only "every hash gets there before `/deploy` is called"
// matters, not the order they arrive in.
/** The units that came with a large canvas's latest facts and were not put into `ev` yet. */
const waiting = new WeakMap<Evaluator, CarriedUnits>();

/** A large canvas's facts arrived with the units made for them off the page (compileWorker.ts's
 *  `facts`): kept as they crossed until one is read ({@link unitHeld}). The latest facts' only:
 *  an earlier canvas's are not read any more. */
export function unitsCarried(ev: Evaluator, built: CarriedUnits | undefined): void {
  if (!built) return;
  waiting.set(ev, built);
  performance.mark("holon:units-carried", { detail: { bytes: built.bytes.byteLength, units: built.count, modules: built.modules?.length ?? 0 } });
}

/** `hash`'s unit is in `ev`. A large canvas's facts (its unit's hash among them) are worked out
 *  off the page (compiler.ts's requestFacts), so the page's own workspace holds no such unit:
 *  the units that came with the facts are put in here, the first time one is asked for. Nothing
 *  is made on the page: it stood still a second for that on a 2,000-node flow. Whatever stages
 *  or reads a unit by a hash from the facts (a deploy, a replay of the draft, a request tried)
 *  asks here first. */
export function unitHeld(ev: Evaluator, hash: string): void {
  try {
    ev.get_unit(hash);
    return;
  } catch {
    // Not held yet: what the worker sent is put in.
  }
  const built = waiting.get(ev);
  if (!built) return;
  waiting.delete(ev);
  const from = performance.now();
  for (const preimage of preimagesOf(built)) {
    try {
      ev.insert(preimage);
    } catch {
      // As a document's units (docUnits.ts): the rest are put in regardless; a unit then
      // missing is said by whoever reads it.
    }
  }
  for (const m of built.modules ?? []) {
    try {
      ev.insert_module(m.engine, m.params);
    } catch {
      // The same.
    }
  }
  performance.measure("holon:units-put-in", { start: from, end: performance.now(), detail: { bytes: built.bytes.byteLength, units: built.count } });
}

/** The unit under `hash`, a hash that came with the canvas's facts ({@link unitHeld}). Every
 *  reader of such a hash on the page asks here or at {@link stageHeld}: a handler tried in the
 *  browser, a deploy, a replay of the draft. */
export function heldUnit(ev: Evaluator, hash: string): WUnit {
  unitHeld(ev, hash);
  return ev.get_unit(hash) as WUnit;
}

/** The closure of the unit under `hash` (a hash that came with the canvas's facts) staged on the
 *  server ({@link unitHeld}). */
export async function stageHeld(ev: Evaluator, hash: string): Promise<void> {
  unitHeld(ev, hash);
  await stageClosure(ev, hash, new Set());
}

export async function stageClosure(ev: Evaluator, hash: string, staged: Set<string>): Promise<void> {
  if (staged.has(hash)) return;
  staged.add(hash); // mark before awaiting anything, so a re-entrant call can't double-queue it
  const unit = ev.get_unit(hash) as WUnit;
  if (unit.body.kind === "Composite") {
    for (const child of unit.body.children) {
      await stageClosure(ev, child, staged);
    }
  }
  // A `map`'s function is its hash; a family's `fn` (`math`'s "sin") is a name, as core reads it.
  const fnParam = (unit.params ?? []).find((p) => p.kind === "Frozen" && p.name === "fn");
  if (fnParam && fnParam.kind === "Frozen" && /^[0-9a-f]{64}$/.test(fnParam.value)) {
    await stageClosure(ev, fnParam.value, staged);
  }
  await stageUnit(buildPreimage(unit));
}
