// A canvas written as text off the page: what the worker is handed is enough to write it.
//
// Guards: for every sample, the canvas with its units (holonText.ts's withUnits, what the page
// sends the worker) is written by an evaluator that knows nothing else to the very text the
// page's own evaluator writes.
//
// Why: the worker's evaluator is new at each request and holds only the units sent with the
// canvas. A unit the canvas names and the page did not send (a list method's function, named by
// its hash in the node's `fn`) was "unresolved" there: after any canvas edit the text pane was
// empty and said the canvas can't be written as text (seen live on a large flow, 2026-12-05),
// where the page's own evaluator wrote it.
//
// If it fails: a flow that uses what the failing sample uses loses its text at the first canvas
// edit when compiles run in the background.

import { readFileSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { Evaluator, initSync } from "../wasm/holon_wasm.js";
import { knownNames } from "./docUnits";
import { fromHex } from "./flowDoc";
import { printHolon, withUnits } from "./holonText";
import { buildSample, samples } from "./samples";
import { flowUnitHash } from "./canvasOps";
import { unitHeld } from "./canvasUnits";
import type { PrimitiveNodeType } from "./PrimitiveNode";
import type { Edge } from "@xyflow/react";

// Before the samples are listed (they are read through the bridge).
initSync({ module: readFileSync(join(process.cwd(), "wasm", "holon_wasm_bg.wasm")) });

type Sent = { units?: string[]; modules?: { engine: string; params: unknown }[] };

/** As compileWorker.ts answers a "print": the canvas as it crossed, in an evaluator of its own. */
function writtenByAWorker(name: string, sent: Sent): string {
  const ev = new Evaluator();
  try {
    for (const hex of sent.units ?? []) ev.insert(fromHex(hex));
    for (const m of sent.modules ?? []) ev.insert_module(m.engine, m.params);
    return ev.print_holon(name, sent, knownNames(), undefined);
  } finally {
    ev.free();
  }
}

describe("a canvas sent to the worker carries every unit its text is written from", () => {
  let functions = 0;
  for (const sample of samples()) {
    it(sample.name, () => {
      const ev = new Evaluator();
      const doc = buildSample(sample, ev);
      const onThePage = printHolon(sample.name, doc, ev);
      // Only the canvas crosses: the units the document was saved with stay behind, as they do
      // for a canvas edited since (useTextPane.ts's canvasDoc).
      const canvas = { nodes: doc.nodes, edges: doc.edges, server: doc.server };
      if (JSON.stringify(doc.nodes).includes('"name":"fn","value":"')) functions++;
      const sent = JSON.parse(JSON.stringify(withUnits(canvas, ev))) as Sent;
      expect(writtenByAWorker(sample.name, sent)).toBe(onThePage);
    });
  }
  it("the samples include canvases that name a function by its hash", () => {
    expect(functions).toBeGreaterThan(0);
  });
});

// Guards: a flow's unit whose hash was worked out off the page (a large canvas's facts,
// compiler.ts's requestFacts) is not in the page's own workspace, and `unitHeld` puts it there:
// the very unit, under the very hash.
//
// Why: the draft's replay staged the unit by that hash straight away, and the page's evaluator
// threw "unresolved" for any canvas above the size worked out off the page (review, 2026-12-05).
// A deploy built it first; a replay did not. If it fails: replaying the draft of a large flow
// fails before anything is sent.
describe("a flow's unit worked out off the page is built on the page before it is read there", () => {
  for (const sample of samples().slice(0, 12)) {
    it(sample.name, () => {
      const page = new Evaluator();
      const doc = buildSample(sample, page);
      const ns = doc.nodes as PrimitiveNodeType[];
      const es = doc.edges as Edge[];
      const port = doc.server?.port ?? "8080";
      // As the worker: an evaluator of its own, with the units the canvas carries.
      const off = new Evaluator();
      const sent = JSON.parse(JSON.stringify(withUnits({ nodes: ns, edges: es }, page))) as Sent;
      for (const hex of sent.units ?? []) off.insert(fromHex(hex));
      for (const m of sent.modules ?? []) off.insert_module(m.engine, m.params);
      const hash = flowUnitHash(ns, es, off, port, doc.server ?? {});
      expect(() => page.get_unit(hash)).toThrow();
      let built = 0;
      const build = () => {
        built++;
        return flowUnitHash(ns, es, page, port, doc.server ?? {});
      };
      unitHeld(page, hash, build);
      expect(built).toBe(1);
      expect(page.get_unit(hash)).toBeTruthy();
      // Held already: not built again.
      unitHeld(page, hash, build);
      expect(built).toBe(1);
    });
  }
});
