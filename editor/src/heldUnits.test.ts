// A hash that came with a large canvas's facts names a unit the page does not hold yet.
//
// Guards: every reader on the page of such a hash (canvasUnits.ts's heldUnit and stageHeld: a
// handler tried in the browser, a deploy, a replay of the draft) reads the very unit under the
// very hash, from the units the worker sent with the facts (carriedUnits.ts), and nothing is
// made on the page for it. What crosses is only what the page did not send.
//
// Why: a large canvas's facts are worked out in a worker's own evaluator (compiler.ts's
// requestFacts), so the page's evaluator threw "unresolved" for the flow's unit and for each
// handler's: a replay of the draft failed before anything was sent, and "Try a request" showed
// the lookup's error in place of the answer (reviews of 2026-12-05). The first fix made the
// units again on the page, which stood still for it: 1.1 s on a 2,000-node flow at a replay of
// the draft (measured 2026-12-06).
//
// If it fails: on a flow above the size worked out off the page, trying a request, deploying or
// replaying the draft fails with an error about a unit, though the flow is sound; or the page
// stands still again while it makes the flow's units a second time.

import { readFileSync, readdirSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it, vi } from "vitest";
import type { Edge } from "@xyflow/react";
import { build_preimage, Evaluator, initSync } from "../wasm/holon_wasm.js";
import { deriveServer, flowUnitHash } from "./canvasOps";
import { heldUnit, stageHeld, unitsCarried } from "./canvasUnits";
import { hashesIn, preimagesOf, unitsToCarry, type UnitSource } from "./carriedUnits";
import { WORDS } from "./compilingWords";
import { fromHex, toHex } from "./flowDoc";
import type { ModuleEntry, WUnit } from "./holon";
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
const sourceOf = (ev: Evaluator): UnitSource => ({ getUnit: (h) => ev.get_unit(h) as WUnit, moduleEntry: (h) => ev.module_entry(h) as ModuleEntry | null, preimage: (u) => build_preimage(u) as Uint8Array });
/** What makes a canvas's units in an evaluator: none of it may run on the page for a reader. */
const MAKERS = ["derive_server", "flow_unit", "secret_marks", "unit_for", "group_of"] as const;

/** The sample on a page, and its facts and units as a worker's own evaluator works them out
 *  (compileWorker.ts's `facts`): what the page sent put in, the canvas derived, what the page
 *  did not send packed to cross. */
function largeCanvas(name: string, { carry = true } = {}) {
  const page = new Evaluator();
  const doc = buildSample(samples().find((s) => s.name === name)!, page);
  const ns = doc.nodes as PrimitiveNodeType[];
  const es = doc.edges as Edge[];
  const port = doc.server?.port ?? "8080";
  const settings = doc.server ?? {};
  const off = new Evaluator();
  const had = new Set<string>();
  const sent = JSON.parse(JSON.stringify(withUnits({ nodes: ns, edges: es }, page))) as Sent;
  for (const hex of sent.units ?? []) had.add(off.insert(fromHex(hex)));
  for (const m of sent.modules ?? []) had.add(off.insert_module(m.engine, m.params));
  const facts = deriveServer(ns, es, off, port, settings);
  const hash = flowUnitHash(ns, es, off, port, settings);
  const named = [hash, ...hashesIn(facts)].filter((h) => {
    try {
      off.get_unit(h);
      return true;
    } catch {
      return false;
    }
  });
  const built = unitsToCarry(named, had, sourceOf(off));
  // As it crosses to the page: a copy of its own (the worker's buffer is handed over).
  const crossed = structuredClone(built);
  const made = MAKERS.map((m) => vi.spyOn(page, m));
  if (carry) unitsCarried(page, crossed);
  return { page, off, facts, hash, named, built, had, madeOnPage: () => made.reduce((n, s) => n + s.mock.calls.length, 0) };
}

describe("a unit named by a large canvas's facts is read on the page from what the worker sent, never made there", () => {
  // Every sample, as if it were large: each hash its facts name, read by the readers' one way in.
  for (const s of samples()) {
    it(`${s.name}: every unit its facts name is on the page after the first read, the very bytes, with nothing made there`, () => {
      const { page, off, named, hash, madeOnPage } = largeCanvas(s.name);
      expect(named).toContain(hash);
      // The premise: the page does not hold the flow's unit.
      expect(() => page.get_unit(hash)).toThrow();
      for (const h of named) expect(toHex(build_preimage(heldUnit(page, h)) as Uint8Array), h).toBe(toHex(build_preimage(off.get_unit(h)) as Uint8Array));
      expect(madeOnPage()).toBe(0);
    });
  }

  it("a request tried in the browser is answered by its handler", () => {
    const { page, facts, madeOnPage } = largeCanvas("hello-api");
    expect(facts.endpoints.length).toBeGreaterThan(0);
    expect(() => page.get_unit(facts.endpoints[0].hash)).toThrow();
    const said = answerLocally(page, facts.endpoints, { method: "GET", url: "/hello/ada", headers: "", body: "" });
    expect(said).toMatchObject({ from: "local", status: 200 });
    expect((said as { body: string }).body).toContain("ada");
    expect(madeOnPage()).toBe(0);
  });

  it("a deploy or a replay of the draft stages its whole unit", async () => {
    const { page, hash, madeOnPage } = largeCanvas("hello-api");
    expect(() => page.get_unit(hash)).toThrow();
    staged.sent = 0;
    await stageHeld(page, hash);
    expect(staged.sent).toBeGreaterThan(1);
    expect(page.get_unit(hash)).toBeTruthy();
    expect(madeOnPage()).toBe(0);
  });

  it("without what the worker sent, the unit is said to be missing: the page does not make it", async () => {
    const { page, facts, hash, madeOnPage } = largeCanvas("hello-api", { carry: false });
    expect(answerLocally(page, facts.endpoints, { method: "GET", url: "/hello/ada", headers: "", body: "" })).toHaveProperty("error");
    // Nothing was let go for a newer answer: it is not said that the graph changed.
    await expect(stageHeld(page, hash)).rejects.not.toThrow(WORDS.unitGone);
    await expect(stageHeld(page, hash)).rejects.toThrow();
    expect(madeOnPage()).toBe(0);
  });

  for (const s of samples()) {
    it(`${s.name}: what the page sent does not cross back, only the units made off the page do`, () => {
      const { off, named, built, had } = largeCanvas(s.name);
      const crossing = [...preimagesOf(built)].map((p) => off.insert(p));
      expect(crossing.length).toBe(built.count);
      for (const h of crossing) expect(had.has(h), `${h} was sent by the page`).toBe(false);
      // And with everything held already, nothing crosses.
      const all = new Set([...had, ...crossing, ...(built.modules ?? []).map((m) => m.hash)]);
      expect(unitsToCarry(named, all, sourceOf(off)).bytes.length).toBe(0);
    });
  }

  const other = samples().filter((s) => s.name !== "hello-api").slice(0, 3);
  const laterFacts = (page: Evaluator, name: string) => {
    const b = largeCanvas(name, { carry: false });
    unitsCarried(page, structuredClone(b.built));
    return b;
  };
  // Facts are worked out anew while a reader waits with the hash it took (a deploy writes the
  // text first: seconds). Why: with one bundle kept, the newer facts' units replaced the unread
  // ones, were put in for the older hash, and the deploy failed with "unresolved" (review of
  // 2026-12-07). If it fails: a deploy or replay started just before a change fails with a
  // lookup error, or reads another version's units.
  describe("a reader holding a hash from before newer facts arrived", () => {
    it("one newer answer: the older hash still finds its own units, and the newer its own after", async () => {
      const a = largeCanvas("hello-api");
      const b = laterFacts(a.page, other[0].name);
      staged.sent = 0;
      await stageHeld(a.page, a.hash);
      expect(staged.sent).toBeGreaterThan(1);
      // The newer answer's units were not spent on it.
      for (const h of b.named) expect(toHex(build_preimage(heldUnit(a.page, h)) as Uint8Array), h).toBe(toHex(build_preimage(b.off.get_unit(h)) as Uint8Array));
      expect(a.madeOnPage()).toBe(0);
    });
    it("more newer answers than are kept: said plainly to be gone, nothing of another version put in for it, nothing made", async () => {
      const a = largeCanvas("hello-api");
      const later = other.slice(0, 2).map((s) => laterFacts(a.page, s.name));
      await expect(stageHeld(a.page, a.hash)).rejects.toThrow(WORDS.unitGone);
      expect(answerLocally(a.page, a.facts.endpoints, { method: "GET", url: "/hello/ada", headers: "", body: "" })).toMatchObject({ error: WORDS.unitGone });
      // The kept answers are untouched: each still reads its own.
      for (const b of later) for (const h of b.named) expect(heldUnit(a.page, h), h).toBeTruthy();
      expect(a.madeOnPage()).toBe(0);
    });
  });

  // Guards: "The graph changed while this was being prepared. Try again." is said only when
  // that is so. Why: every unit not found was answered with it, so units that could not be put
  // in, or a hash the answer did not carry, said the graph had changed, and trying again said
  // it for ever (review of 2026-12-08). If it fails: a person is told to try again at something
  // that trying again cannot mend, and the real fault is hidden.
  describe("a unit missing for another reason than a newer answer says its own fault", () => {
    it("units that can't be put in (the bytes spoiled on the way): not 'the graph changed', the first time or the next", async () => {
      const a = largeCanvas("hello-api", { carry: false });
      const spoiled = structuredClone(a.built);
      spoiled.bytes.fill(0xff);
      unitsCarried(a.page, spoiled);
      for (const again of [1, 2]) {
        await expect(stageHeld(a.page, a.hash), `try ${again}`).rejects.not.toThrow(WORDS.unitGone);
        // Nor the core's own error: the plain sentence, which does not say to try again.
        await expect(stageHeld(a.page, a.hash), `try ${again}`).rejects.toThrow(WORDS.unitMissing);
      }
      expect(answerLocally(a.page, a.facts.endpoints, { method: "GET", url: "/hello/ada", headers: "", body: "" })).not.toMatchObject({ error: WORDS.unitGone });
      expect(a.madeOnPage()).toBe(0);
    });
    it("a hash the answer did not carry: not 'the graph changed'", () => {
      const a = largeCanvas("hello-api");
      const never = "0".repeat(64);
      expect(() => heldUnit(a.page, never)).toThrow(WORDS.unitMissing);
      expect(() => heldUnit(a.page, never)).not.toThrow(WORDS.unitGone);
    });
    // The list of answers let go is matched by hash, and a graph put back to an earlier shape
    // has that shape's hash again.
    it("an answer let go, then the graph back at that shape and its new answer spoiled: not 'the graph changed', however often", async () => {
      const a = largeCanvas("hello-api");
      for (const s of other.slice(0, 2)) laterFacts(a.page, s.name);
      await expect(stageHeld(a.page, a.hash)).rejects.toThrow(WORDS.unitGone);
      // Back at the first shape: an answer for its hash again, whose units can't be put in.
      const spoiled = structuredClone(a.built);
      spoiled.bytes.fill(0xff);
      unitsCarried(a.page, spoiled);
      for (const again of [1, 2]) await expect(stageHeld(a.page, a.hash), `try ${again}`).rejects.toThrow(WORDS.unitMissing);
    });
    it("a hash both an answer let go and an answer kept are for: read from the one kept", async () => {
      const a = largeCanvas("hello-api");
      laterFacts(a.page, other[0].name);
      // The same graph's answer again, then one more: the first is pushed out, its twin is kept.
      unitsCarried(a.page, structuredClone(a.built));
      staged.sent = 0;
      await stageHeld(a.page, a.hash);
      expect(staged.sent).toBeGreaterThan(1);
    });
  });

  it("the readers are the three known, and each reads through canvasUnits.ts with no way to make the unit", () => {
    const src = join(process.cwd(), "src");
    const callers = readdirSync(src)
      .filter((f) => /\.tsx?$/.test(f) && !/\.test\.tsx?$/.test(f) && f !== "canvasUnits.ts")
      .filter((f) => /\b(heldUnit|stageHeld|unitHeld)\(/.test(readFileSync(join(src, f), "utf8")));
    expect(callers.sort()).toEqual(["App.tsx", "TryRequest.tsx", "useDeployFlow.ts"]);
    // One argument beside the evaluator: the hash. Nothing to make it with is passed.
    for (const f of callers) for (const call of readFileSync(join(src, f), "utf8").match(/\b(heldUnit|stageHeld|unitHeld)\([^)]*\)/g) ?? []) expect(call.split(",").length, `${f}: ${call}`).toBe(2);
  });
});
