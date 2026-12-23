// The text and the graph, linked by each node's range (textLink.ts; docs/L4s/text-graph-link-L4.md),
// against the real core: the cursor picks the node under it, past an emoji too; nodes one
// expression lowers to are picked together; and a run of `calc` dims exactly what it didn't run.

import { readFileSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import type { Edge } from "@xyflow/react";
import { initSync, Evaluator } from "../wasm/holon_wasm.js";
import { buildPreimage, type WUnit, type WValue } from "./holon";
import { unitFor } from "./canvasUnits";
import { compileHolon, type TextRange } from "./holonText";
import type { PrimitiveNodeType } from "./PrimitiveNode";
import { replay, type ReplayNode } from "./replay";
import { dimmed, pickAt } from "./textLink";

initSync({ module: readFileSync(join(process.cwd(), "wasm", "holon_wasm_bg.wasm")) });

const SIGN = 'import { base64, flow, route } from "holon"\n\nflow("f", { deployment: { port: 8199 } })\n\nroute.post("/x", (req) => ({ said: "😀 hi", body_base64: base64(req.body.toUpperCase()) }))\n';

/** What each picked node is, by its primitive's name. */
const named = (doc: { nodes: unknown[] }, ids: string[]) => ids.map((id) => (doc.nodes as PrimitiveNodeType[]).find((n) => n.id === id)?.data.name);
const written = (text: string, rs: TextRange[]) => rs.map((r) => text.slice(r.from, r.to));

describe("the text and the graph, linked", () => {
  it("picks the innermost node under the cursor, in UTF-16 offsets past an emoji", () => {
    const { doc, spans } = compileHolon(SIGN, new Evaluator());
    const at = (s: string, k = 0) => SIGN.indexOf(s) + k;
    expect(named(doc, pickAt(spans, at("base64(")))).toEqual(["base64"]);
    expect(named(doc, pickAt(spans, at("toUpperCase(", 3)))).toEqual(["uppercase"]);
    // Inside the call's receiver: still the call written over it (req.body is a port, no node).
    expect(named(doc, pickAt(spans, at("req.body", 2)))).toEqual(["uppercase"]);
    expect(named(doc, pickAt(spans, at("😀")))).toEqual(["const"]);
    expect(pickAt(spans, at("port"))).toEqual([]);
  });

  it("picks the nodes one expression lowers to together, and a choice by what is written of it alone", () => {
    const text = readFileSync(join(process.cwd(), "..", "crates", "holon-author", "samples", "calc.holon.ts"), "utf8");
    const { doc, spans } = compileHolon(text, new Evaluator());
    // Where each is written in the code, not in the comments above it.
    const at = (s: string) => text.indexOf(s, text.indexOf("\nflow("));
    // A case's pattern is compared twice, each written there: once to choose the answer's value
    // and once its status, as the route answers 400 past the switch.
    expect(named(doc, pickAt(spans, at('"add"') + 1))).toEqual(["const", "const", "strict_equals", "strict_equals"]);
    // Between a case's pattern and its value: the guard choosing it.
    expect(named(doc, pickAt(spans, at("return a + b") - 1))).toEqual(["guard"]);
    // The calculation, with what ties it to its case: a calculation can fail (stage 3 step 6), so
    // it is made where its case is taken, by steps placed for it and written where it is. Each
    // of those leads to the calculation's trigger.
    const picked = pickAt(spans, at("a + b") + 2);
    const nodes = doc.nodes as PrimitiveNodeType[];
    const add = picked.filter((id) => nodes.find((n) => n.id === id)?.data.name === "add");
    expect(add).toHaveLength(1);
    const edges = doc.edges as Edge[];
    const leadsTo = (from: string, seen = new Set<string>()): boolean =>
      edges.some((e) => {
        if (e.source !== from) return false;
        if (e.target === add[0] && e.targetHandle === "trigger") return true;
        if (seen.has(e.target)) return false;
        seen.add(e.target);
        return leadsTo(e.target, seen);
      });
    expect(picked.filter((id) => id !== add[0] && !leadsTo(id))).toEqual([]);
  });

  it("dims what a run of calc didn't run: the values of the arms not chosen, not their patterns", () => {
    const text = readFileSync(join(process.cwd(), "..", "crates", "holon-author", "samples", "calc.holon.ts"), "utf8");
    const ev = new Evaluator();
    const { doc, spans } = compileHolon(text, ev);
    const evalNode = (node: ReplayNode, inputs: (WValue | null)[]) => {
      const hash = unitFor(node as PrimitiveNodeType, ev);
      return ev.eval(buildPreimage(ev.get_unit(hash) as WUnit), inputs) as (WValue | null)[];
    };
    const json = '{"op": "div", "a": 1, "b": 4}';
    const request: WValue = {
      type: "Record",
      value: [
        ["method", { type: "Text", value: "POST" }],
        ["path", { type: "Text", value: "/calc" }],
        ["params", { type: "Record", value: [] }],
        ["query", { type: "Record", value: [] }],
        ["headers", { type: "Record", value: [] }],
        ["body", { type: "Text", value: json }],
      ],
    };
    const run = replay(doc.nodes as PrimitiveNodeType[], doc.edges as Edge[], { kind: "request", route: "POST /calc", request, sourced: [], state_before: {} }, evalNode);
    // The calculations of the cases not taken are walked to for their failure, which the answer
    // reads, and held back, their tie not there (stage 3 step 6): the run didn't reach them.
    const ran = new Set(run.order);
    const unreached = (id: string) => run.held?.get(id) === "trigger";
    expect(named(doc, run.order.filter((id) => !unreached(id) && (doc.nodes as PrimitiveNodeType[]).find((n) => n.id === id)?.data.name === "divide"))).toEqual(["divide"]);
    // And both 400s it didn't answer: the early return's number (the route's answer is put
    // together where that return is written, so the rest of `status(400)` there stays lit) and the
    // one past the switch.
    expect(written(text, dimmed(spans, (id) => ran.has(id), unreached))).toEqual(["400", "a + b", "a - b", "a * b", "-a", "status(400)"]);
    // The divide ran and gave its value, no failure: a division by zero is answered 400 before the
    // switch (stage 3 step 6), so the case is taken only with a divisor that can divide.
    const divide = (doc.nodes as PrimitiveNodeType[]).find((n) => n.data.name === "divide")!;
    const [value, failed] = run.traces.get(divide.id)?.outputs ?? [];
    expect(value).toEqual({ type: "Number", value: 0.25 });
    expect(failed).toBeNull();
  });

  it("keeps a range lit when any node written over it ran, and never dims what no node is written over", () => {
    const spans = new Map<string, TextRange>([
      ["outer", { from: 0, to: 10 }],
      ["inner", { from: 2, to: 5 }],
      ["twin-a", { from: 6, to: 8 }],
      ["twin-b", { from: 6, to: 8 }],
      ["apart", { from: 12, to: 14 }],
    ]);
    expect(dimmed(spans, (id) => id === "outer" || id === "twin-b")).toEqual([
      { from: 2, to: 5 },
      { from: 12, to: 14 },
    ]);
    expect(dimmed(spans, (id) => id !== "outer")).toEqual([
      { from: 0, to: 2 },
      { from: 5, to: 6 },
      { from: 8, to: 10 },
    ]);
    // A step the run didn't reach dims its range, though what is placed for it there ran.
    expect(dimmed(spans, () => true, (id) => id === "twin-a")).toEqual([{ from: 6, to: 8 }]);
  });
});
