// A hash that came with a large canvas's facts names a unit the page does not hold yet.
//
// Guards: every reader on the page of such a hash (canvasUnits.ts's heldUnit and stageHeld: a
// handler tried in the browser, a deploy, a replay of the draft) builds the unit there first, and
// then reads the very unit under the very hash.
//
// Why: a large canvas's facts are worked out in a worker's own evaluator (compiler.ts's
// requestFacts), so the page's evaluator threw "unresolved" for the flow's unit and for each
// handler's: a replay of the draft failed before anything was sent, and "Try a request" showed
// the lookup's error in place of the answer (reviews of 2026-12-05).
//
// If it fails: on a flow above the size worked out off the page, trying a request, deploying or
// replaying the draft fails with an error about a unit, though the flow is sound.

import { readFileSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it, vi } from "vitest";
import type { Edge } from "@xyflow/react";
import { Evaluator, initSync } from "../wasm/holon_wasm.js";
import { deriveServer, flowUnitHash } from "./canvasOps";
import { stageHeld } from "./canvasUnits";
import { fromHex } from "./flowDoc";
import { withUnits } from "./holonText";
import type { PrimitiveNodeType } from "./PrimitiveNode";
import { buildSample, samples } from "./samples";
import { answerLocally } from "./TryRequest";

const staged = vi.hoisted(() => ({ sent: 0 }));
vi.mock("./server", async (actual) => ({
  ...(await actual<typeof import("./server")>()),
  stageUnit: async () => {
    staged.sent++;
  },
}));

initSync({ module: readFileSync(join(process.cwd(), "wasm", "holon_wasm_bg.wasm")) });

type Sent = { units?: string[]; modules?: { engine: string; params: unknown }[] };

/** The sample on a page, and its facts as a worker's own evaluator works them out. */
function largeCanvas(name: string) {
  const page = new Evaluator();
  const doc = buildSample(samples().find((s) => s.name === name)!, page);
  const ns = doc.nodes as PrimitiveNodeType[];
  const es = doc.edges as Edge[];
  const port = doc.server?.port ?? "8080";
  const settings = doc.server ?? {};
  const off = new Evaluator();
  const sent = JSON.parse(JSON.stringify(withUnits({ nodes: ns, edges: es }, page))) as Sent;
  for (const hex of sent.units ?? []) off.insert(fromHex(hex));
  for (const m of sent.modules ?? []) off.insert_module(m.engine, m.params);
  const facts = deriveServer(ns, es, off, port, settings);
  let built = 0;
  const build = () => {
    built++;
    return deriveServer(ns, es, page, port, settings);
  };
  return { page, facts, build, builtTimes: () => built, hash: flowUnitHash(ns, es, off, port, settings) };
}

describe("a unit named by a large canvas's facts is built on the page before it is read there", () => {
  it("a request tried in the browser is answered by its handler", () => {
    const { page, facts, build, builtTimes } = largeCanvas("hello-api");
    expect(facts.endpoints.length).toBeGreaterThan(0);
    // The premise: the page holds no such unit.
    expect(() => page.get_unit(facts.endpoints[0].hash)).toThrow();
    const said = answerLocally(page, facts.endpoints, { method: "GET", url: "/hello/ada", headers: "", body: "" }, build);
    expect(said).toMatchObject({ from: "local", status: 200 });
    expect((said as { body: string }).body).toContain("ada");
    expect(builtTimes()).toBe(1);
    // Held now: not built again.
    answerLocally(page, facts.endpoints, { method: "GET", url: "/hello/ada", headers: "", body: "" }, build);
    expect(builtTimes()).toBe(1);
  });

  it("a deploy or a replay of the draft stages its whole unit", async () => {
    const { page, build, builtTimes, hash } = largeCanvas("hello-api");
    expect(() => page.get_unit(hash)).toThrow();
    staged.sent = 0;
    await stageHeld(page, hash, build);
    expect(builtTimes()).toBe(1);
    expect(staged.sent).toBeGreaterThan(1);
    expect(page.get_unit(hash)).toBeTruthy();
  });
});
