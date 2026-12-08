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
import { printed } from "./printed";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { Evaluator, initSync } from "../wasm/holon_wasm.js";
import { knownNames } from "./docUnits";
import { fromHex } from "./flowDoc";
import { printHolon, withUnits } from "./holonText";
import { buildSample, samples } from "./samples";

// Before the samples are listed (they are read through the bridge).
initSync({ module: readFileSync(join(process.cwd(), "wasm", "holon_wasm_bg.wasm")) });

type Sent = { units?: string[]; modules?: { engine: string; params: unknown }[] };

/** As compileWorker.ts answers a "print": the canvas as it crossed, in an evaluator of its own. */
function writtenByAWorker(name: string, sent: Sent): string {
  const ev = new Evaluator();
  try {
    for (const hex of sent.units ?? []) ev.insert(fromHex(hex));
    for (const m of sent.modules ?? []) ev.insert_module(m.engine, m.params);
    return printed(ev, name, sent, knownNames(), undefined, false);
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
