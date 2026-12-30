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
import { dimmed, outermostRan, pickAt, valueOutputs } from "./textLink";

initSync({ module: readFileSync(join(process.cwd(), "wasm", "holon_wasm_bg.wasm")) });

const SIGN = 'import { base64, flow, route } from "holon"\n\nflow("f", { deployment: { port: 8199 } })\n\nroute.post("/x", (req) => ({ said: "😀 hi", body_base64: base64(req.body.toUpperCase()) }))\n';

/** What each picked node is, by its primitive's name. */
const named = (doc: { nodes: unknown[] }, ids: string[]) => ids.map((id) => (doc.nodes as PrimitiveNodeType[]).find((n) => n.id === id)?.data.name);
const written = (text: string, rs: TextRange[]) => rs.map((r) => text.slice(r.from, r.to));

/** `calc` compiled and replayed for a request of `op` with a 1 and b 4: what ran, and what didn't. */
function calcRun(op: string) {
  const text = readFileSync(join(process.cwd(), "..", "crates", "holon-author", "samples", "calc.holon.ts"), "utf8");
  const ev = new Evaluator();
  const { doc, spans, names } = compileHolon(text, ev);
  const evalNode = (node: ReplayNode, inputs: (WValue | null)[]) => {
    const hash = unitFor(node as PrimitiveNodeType, ev);
    return ev.eval(buildPreimage(ev.get_unit(hash) as WUnit), inputs) as (WValue | null)[];
  };
  const json = `{"op": "${op}", "a": 1, "b": 4}`;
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
  return { text, doc, spans, names, run, ran, unreached };
}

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
    // Between a case's pattern and its value: the guards choosing it, its value's and its
    // status's, as its pattern is compared for each. (The status's 200 is written where the
    // answer is: written over the whole switch, its guard ran on to the closing brace, and the
    // cursor on a `case` below picked the guard of the case above it.)
    expect(named(doc, pickAt(spans, at("return a + b") - 1))).toEqual(["guard", "guard"]);
    expect(named(doc, pickAt(spans, at('case "sub"')))).not.toContain("guard");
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
    // And the 200 the case answers with, a node made with no text of its own: it has its
    // answer's span and is picked with it (the link's design, §3), one const of 200.
    const status = picked.filter((id) => id !== add[0] && !leadsTo(id));
    expect(status.map((id) => nodes.find((n) => n.id === id)!).map((n) => [n.data.name, n.data.params.map((p) => (p.kind === "Frozen" ? String(p.value) : p.name))])).toEqual([["const", ["200", "Number"]]]);
  });

  it("dims what a run of calc didn't run: the values of the arms not chosen, not their patterns", () => {
    const { text, doc, spans, run, ran, unreached } = calcRun("div");
    expect(named(doc, run.order.filter((id) => !unreached(id) && (doc.nodes as PrimitiveNodeType[]).find((n) => n.id === id)?.data.name === "divide"))).toEqual(["divide"]);
    // The neg case, below the one taken, is never tested, as in JavaScript: the guard choosing
    // it didn't run, so what is written between its pattern and its value dims with the value
    // (its pattern stays lit, compared for the 400 past the switch). And both 400s it didn't
    // answer: the early return's number (the route's answer is put together where that return is
    // written, so the rest of `status(400)` there stays lit) and the one past the switch.
    expect(written(text, dimmed(spans, (id) => ran.has(id), unreached))).toEqual(["400", "a + b", "a - b", "a * b", ":\n      return -a", "status(400)"]);
    // The divide ran and gave its value, no failure: a division by zero is answered 400 before the
    // switch (stage 3 step 6), so the case is taken only with a divisor that can divide.
    const divide = (doc.nodes as PrimitiveNodeType[]).find((n) => n.data.name === "divide")!;
    const [value, failed] = run.traces.get(divide.id)?.outputs ?? [];
    expect(value).toEqual({ type: "Number", value: 0.25 });
    expect(failed).toBeNull();
  });

  it("never dims a case's pattern, the case words or the switch's braces, whichever case a run takes", () => {
    // A case's default 200 is written where its answer is, as its body is: written over the
    // whole switch, a case below the one taken (never tested) dimmed the switch's text from its
    // pattern to the closing brace, the `case` words below it and the brace with it.
    for (const op of ["add", "sub", "mul", "div", "neg"]) {
      const { text, spans, ran, unreached } = calcRun(op);
      const from = text.indexOf("switch (");
      const to = text.indexOf("\n  }", from) + 4;
      const off = dimmed(spans, (id) => ran.has(id), unreached).filter((r) => r.from < to && r.to > from);
      const dark = new Set<number>(off.flatMap((r) => Array.from({ length: r.to - r.from }, (_, k) => r.from + k)));
      const lit = (at: number, n: number) => Array.from({ length: n }, (_, k) => at + k).every((i) => !dark.has(i));
      for (let at = text.indexOf("case ", from); at !== -1 && at < to; at = text.indexOf("case ", at + 1)) {
        const end = text.indexOf(":", at);
        expect(lit(at, end - at), `${op}: ${JSON.stringify(text.slice(at, end))}`).toBe(true);
      }
      expect(lit(text.indexOf("{", from), 1), `${op}: the switch's opening brace`).toBe(true);
      expect(lit(to - 1, 1), `${op}: the switch's closing brace`).toBe(true);
      // And the value of every case but the one taken dims.
      for (const [o, v] of [["add", "a + b"], ["sub", "a - b"], ["mul", "a * b"], ["div", "a / b"], ["neg", "-a"]]) {
        const at = text.indexOf(`return ${v}`, from) + "return ".length;
        expect(lit(at, v.length), `${op}: ${v}`).toBe(o === op);
      }
    }
  });

  it("shows the outermost step that ran under the cursor, not what is placed for it there", () => {
    // Under `a / b`: the division, the tie that holds it to its case (stage 3 step 6), and what
    // the case places beside its answer (its 200, the guard passing its test on). Under
    // `req.json.op`: the read and its tie. Under a pattern: its const and its `equals`, twice.
    const { text, doc, spans, run } = calcRun("div");
    const edges = doc.edges as Edge[];
    const shown = (at: number) => named(doc, [outermostRan(pickAt(spans, at), edges, run.order)!]);
    expect(pickAt(spans, text.indexOf("return a / b") + "return a / b".length).length).toBeGreaterThan(1);
    expect(shown(text.indexOf("return a / b") + "return a / b".length)).toEqual(["divide"]);
    expect(shown(text.indexOf("req.json.op") + "req.json.o".length)).toEqual(["field"]);
    expect(shown(text.indexOf('case "add"') + 'case "a'.length)).toEqual(["strict_equals"]);
    // None of them ran: nothing to show.
    expect(outermostRan(["x", "y"], [], ["z"])).toBeUndefined();
  });

  it("notes a name's value beside it, a read's or a calculation's though it can fail, never its failure", () => {
    // Since stage 3 a read and a calculation can fail: each has a `failed` output after its
    // value's, and a name they give was noted with nothing (two outputs, not one value).
    const { doc, names, run } = calcRun("div");
    const nodes = doc.nodes as PrimitiveNodeType[];
    const noted = (name: string) => {
      const id = [...names].find(([, n]) => n === name)![0];
      const node = nodes.find((n) => n.id === id)!;
      return { failed: node.data.outputs.at(-1)?.name, values: valueOutputs(run.traces.get(id)!.outputs, node.data.outputs) };
    };
    expect(noted("a")).toEqual({ failed: "failed", values: [{ type: "Number", value: 1 }] });
    expect(noted("b")).toEqual({ failed: "failed", values: [{ type: "Number", value: 4 }] });
    // A step that can't fail is noted with all it gives; a failure output only when it is last.
    expect(valueOutputs([1, 2], [{ name: "out" }, { name: "rest" }])).toEqual([1, 2]);
    expect(valueOutputs([1, null], [{ name: "failed" }, { name: "out" }])).toEqual([1, null]);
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
