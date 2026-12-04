// The text pane and the canvas as one flow (docs/L4s/text-pane-L4.md). A text compiles to fresh
// node ids at the builder's places, so each node is matched to the canvas's: by what it is in the
// text (its name, or where it is written: the input of the node it feeds), so an edit keeps every
// node it didn't touch where it was, with its id (selection, the Inspector and undo hold ids).
// Positions are not part of a program: they live on the canvas only.

import type { Edge } from "@xyflow/react";
import type { PrimitiveNodeType } from "./PrimitiveNode";

export type Graph = { nodes: PrimitiveNodeType[]; edges: Edge[] };

/** A text compiled, and which canvas node each of its nodes is. */
export type Synced = { graph: Graph; names: Map<string, string>; toCanvas: Map<string, string> };

/** JSON with each object's keys in order: the same value says the same, however it was built. */
export const stable = (v: unknown): string =>
  Array.isArray(v) ? `[${v.map(stable).join(",")}]` : v !== null && typeof v === "object" ? `{${Object.keys(v).sort().map((k) => `${JSON.stringify(k)}:${stable((v as Record<string, unknown>)[k])}`).join(",")}}` : JSON.stringify(v);

/** What a node is, apart from its wiring, its params and its place. */
const kindOf = (n: PrimitiveNodeType) => stable([n.data.name, n.data.body]);
const paramsOf = (n: PrimitiveNodeType) => stable(n.data.params ?? []);
const param = (n: PrimitiveNodeType, name: string) => {
  const p = n.data.params?.find((q) => q.name === name);
  return p && p.kind === "Frozen" ? p.value : "";
};

/**
 * Which node of `b` each node of `a` is, for two documents of one graph (a canvas, and its text
 * compiled back): nodes are told apart by what they are and, round by round, by what they are
 * wired to and by which ports (colour refinement); nodes still alike are paired by their params,
 * then in order. A node of `a` with no like node in `b` is left out.
 */
export function sameGraph(a: Graph, b: Graph): Map<string, string> {
  // Asked again for the same two documents (each row picked asks), the last answer.
  if (lastSame && lastSame.a.nodes === a.nodes && lastSame.a.edges === a.edges && lastSame.b.nodes === b.nodes && lastSame.b.edges === b.edges) return lastSame.to;
  const to = sameAsIs(a, b) ?? sameByShape(a, b);
  lastSame = { a, b, to };
  return to;
}

let lastSame: { a: Graph; b: Graph; to: Map<string, string> } | null = null;

const wireOf = (e: Edge) => `${e.source}\u0000${e.sourceHandle ?? ""}\u0000${e.target}\u0000${e.targetHandle ?? ""}`;

/** The two documents are one canvas (the canvas was made from this compile, and nothing in it
 *  changed since): each node of `a` is in `b` under its own id with the very same data, and the
 *  wires are the same ones. Then each node is itself, and nothing has to be told apart: for a
 *  large flow the telling apart was seconds (measured in the trial). Null when they differ. */
function sameAsIs(a: Graph, b: Graph): Map<string, string> | null {
  if (a.nodes.length !== b.nodes.length || a.edges.length !== b.edges.length) return null;
  const inB = new Map(b.nodes.map((n) => [n.id, n]));
  if (inB.size !== b.nodes.length) return null;
  const to = new Map<string, string>();
  for (const n of a.nodes) {
    const m = inB.get(n.id);
    if (!m || (m !== n && m.data !== n.data)) return null;
    to.set(n.id, n.id);
  }
  if (to.size !== a.nodes.length) return null;
  const wires = new Set(b.edges.map(wireOf));
  if (wires.size !== b.edges.length) return null;
  for (const e of a.edges) if (!wires.has(wireOf(e))) return null;
  return to;
}

function sameByShape(a: Graph, b: Graph): Map<string, string> {
  const codes = new Map<string, number>();
  const code = (s: string) => {
    let c = codes.get(s);
    if (c === undefined) codes.set(s, (c = codes.size));
    return c;
  };
  const colour = (g: Graph) => new Map(g.nodes.map((n) => [n.id, code(kindOf(n))]));
  let ca = colour(a);
  let cb = colour(b);
  const refine = (g: Graph, c: Map<string, number>) => {
    const ins = new Map<string, string[]>();
    const outs = new Map<string, string[]>();
    const add = (m: Map<string, string[]>, id: string, s: string) => {
      const had = m.get(id);
      if (had) had.push(s);
      else m.set(id, [s]);
    };
    for (const e of g.edges) {
      add(ins, e.target, `${e.targetHandle}<${e.sourceHandle}:${c.get(e.source)}`);
      add(outs, e.source, `${e.sourceHandle}>${e.targetHandle}:${c.get(e.target)}`);
    }
    return new Map(g.nodes.map((n) => [n.id, code(JSON.stringify([c.get(n.id), (ins.get(n.id) ?? []).sort(), (outs.get(n.id) ?? []).sort()]))]));
  };
  const classes = (c: Map<string, number>) => new Set(c.values()).size;
  for (let round = 0; round < a.nodes.length + 1; round++) {
    const na = refine(a, ca);
    const nb = refine(b, cb);
    const settled = classes(na) === classes(ca) && classes(nb) === classes(cb);
    ca = na;
    cb = nb;
    if (settled) break;
  }
  const out = new Map<string, string>();
  const taken = new Set<string>();
  // The first node of `b` not yet taken that is alike (first by its params too, then by its
  // colour alone), as looking through `b` for each node of `a` found it: `b`'s nodes are lined
  // up by what makes them alike once, since that looking was the square of a large flow's nodes.
  for (const pass of [true, false]) {
    const alike = (n: PrimitiveNodeType, c: Map<string, number>) => (pass ? `${c.get(n.id)}\u0000${paramsOf(n)}` : `${c.get(n.id)}`);
    const lines = new Map<string, { ids: string[]; at: number }>();
    for (const m of b.nodes) {
      const k = alike(m, cb);
      const line = lines.get(k);
      if (line) line.ids.push(m.id);
      else lines.set(k, { ids: [m.id], at: 0 });
    }
    for (const n of a.nodes) {
      if (out.has(n.id)) continue;
      const line = lines.get(alike(n, ca));
      if (!line) continue;
      while (line.at < line.ids.length && taken.has(line.ids[line.at])) line.at++;
      if (line.at < line.ids.length) {
        out.set(n.id, line.ids[line.at]);
        taken.add(line.ids[line.at]);
      }
    }
  }
  return out;
}

/**
 * Each node's key in a compiled text: what it is called (`=name`), a route's request by its
 * route, a node that feeds others by where it is written (`<consumer's key>.<input>`), a node
 * that feeds nothing by what it is and the first named thing it reads. Unique within the text.
 */
export function textKeys(g: Graph, names: Map<string, string>): Map<string, string> {
  const keys = new Map<string, string>();
  const used = new Map<string, number>();
  const unique = (k: string) => {
    const n = used.get(k) ?? 0;
    used.set(k, n + 1);
    return n === 0 ? k : `${k}~${n}`;
  };
  const byId = new Map(g.nodes.map((n) => [n.id, n]));
  // Each node's wires out and in, in the edges' order, found once (filtering every edge for
  // every node was nodes times wires).
  const from = new Map<string, Edge[]>();
  const into = new Map<string, Edge[]>();
  for (const e of g.edges) {
    const f = from.get(e.source);
    if (f) f.push(e);
    else from.set(e.source, [e]);
    const t = into.get(e.target);
    if (t) t.push(e);
    else into.set(e.target, [e]);
  }
  const none: Edge[] = [];
  const feeds = (id: string) => from.get(id) ?? none;
  // Anchors: a route's request, then names.
  for (const n of g.nodes) {
    if (n.data.name === "request" && n.data.body.kind !== "Composite") keys.set(n.id, unique(`route ${param(n, "method")} ${param(n, "path")}`));
    else if (n.data.name === "websocket" && n.data.body.kind !== "Composite") keys.set(n.id, unique(`websocket ${param(n, "path")} ${param(n, "on")}`));
    else if (names.has(n.id)) keys.set(n.id, unique(`=${names.get(n.id)}`));
  }
  // What feeds nothing: by what it is and the first anchored thing it reads.
  for (const n of g.nodes) {
    if (keys.has(n.id) || feeds(n.id).length > 0) continue;
    const read = (into.get(n.id) ?? none).filter((e) => keys.has(e.source)).sort((x, y) => String(x.targetHandle).localeCompare(String(y.targetHandle)))[0];
    keys.set(n.id, unique(read ? `${n.data.name}<${keys.get(read.source)}.${read.targetHandle}` : n.data.name));
  }
  // The rest: where it is written, the input of the first node it feeds.
  const keyOf = (id: string, seen: Set<string>): string => {
    const known = keys.get(id);
    if (known !== undefined) return known;
    const first = feeds(id).find((e) => !seen.has(e.target));
    const k = unique(first ? `${keyOf(first.target, new Set([...seen, id]))}.${first.targetHandle}` : (byId.get(id)?.data.name ?? id));
    keys.set(id, k);
    return k;
  };
  for (const n of g.nodes) keyOf(n.id, new Set([n.id]));
  return keys;
}

/** The text the canvas was printed as, compiled: `toCanvas` from the two being one graph. */
export function syncedFromCanvas(canvas: Graph, compiled: Graph, names: Map<string, string>): Synced {
  return { graph: compiled, names, toCanvas: sameGraph(compiled, canvas) };
}

const BESIDE = { x: 240, y: 110 };

/**
 * The canvas a text stands for (`next`, compiled), after the text `prev` stood for `canvas`:
 * a node `prev` and `next` share by key keeps its canvas id and place (and what the canvas
 * knows of it beyond the text, such as the saved flow it was placed from); a new node gets an id
 * of `freshId` and a place beside the first node it feeds, else beside the first it reads, else
 * the builder's.
 */
export function carryOver(prev: Synced, next: { graph: Graph; names: Map<string, string> }, canvas: PrimitiveNodeType[], freshId: (base: string) => string): Graph & { toCanvas: Map<string, string> } {
  const before = new Map([...textKeys(prev.graph, prev.names)].map(([id, k]) => [k, id]));
  const keys = textKeys(next.graph, next.names);
  const onCanvas = new Map(canvas.map((n) => [n.id, n]));
  const toCanvas = new Map<string, string>();
  const placed = new Map<string, { x: number; y: number }>();
  const nodes = new Map<string, PrimitiveNodeType>();
  // The canvas ids taken so far (a set: looking through every one taken, for every node, was
  // the square of a large flow's nodes).
  const taken = new Set<string>();
  for (const n of next.graph.nodes) {
    const was = before.get(keys.get(n.id) ?? "");
    const old = was === undefined ? undefined : onCanvas.get(prev.toCanvas.get(was) ?? "");
    const free = old !== undefined && !taken.has(old.id);
    // The same node only if it is the same kind; another kind written in its place takes its
    // place, under an id of its own.
    const same = free && kindOf(old) === kindOf(n);
    const id = same ? old.id : freshId(n.data.name);
    toCanvas.set(n.id, id);
    taken.add(id);
    const source = same && old.data.source ? { source: old.data.source } : {};
    if (free) placed.set(id, old.position);
    nodes.set(n.id, { ...n, id, data: { ...n.data, ...source } });
  }
  // New nodes beside what they feed or read, as those get places.
  const beside = new Map<string, number>();
  for (let pass = 0, last = -1; pass < next.graph.nodes.length && placed.size < nodes.size && placed.size !== last; pass++) {
    // A pass that places nothing leaves nothing for a later one to place beside.
    last = placed.size;
    for (const n of next.graph.nodes) {
      const id = toCanvas.get(n.id)!;
      if (placed.has(id)) continue;
      const fed = next.graph.edges.find((e) => e.source === n.id && placed.has(toCanvas.get(e.target)!));
      const read = fed ? undefined : next.graph.edges.find((e) => e.target === n.id && placed.has(toCanvas.get(e.source)!));
      const anchor = fed ? toCanvas.get(fed.target)! : read ? toCanvas.get(read.source)! : undefined;
      if (!anchor) continue;
      const k = beside.get(anchor) ?? 0;
      beside.set(anchor, k + 1);
      const at = placed.get(anchor)!;
      placed.set(id, { x: at.x + (fed ? -BESIDE.x : BESIDE.x), y: at.y + k * BESIDE.y });
    }
  }
  const out = next.graph.nodes.map((n) => {
    const node = nodes.get(n.id)!;
    return { ...node, position: placed.get(node.id) ?? n.position };
  });
  const edges = next.graph.edges.map((e) => {
    const source = toCanvas.get(e.source) ?? e.source;
    const target = toCanvas.get(e.target) ?? e.target;
    return { ...e, id: `${source}.${e.sourceHandle}-${target}.${e.targetHandle}`, source, target };
  });
  return { nodes: out, edges, toCanvas };
}

/** How many comments a text has (line and block comments, outside strings): what a reprint would drop. */
export function commentCount(text: string): number {
  let count = 0;
  // The quote a string or template is in: a `//` there is text.
  let quote: string | null = null;
  for (let i = 0; i < text.length; i++) {
    const c = text[i];
    if (quote) {
      if (c === "\\") i++;
      else if (c === quote || (c === "\n" && quote !== "`")) quote = null;
    } else if (c === '"' || c === "'" || c === "`") quote = c;
    else if (c === "/" && text[i + 1] === "/") {
      count++;
      const end = text.indexOf("\n", i);
      i = end < 0 ? text.length : end;
    } else if (c === "/" && text[i + 1] === "*") {
      count++;
      const end = text.indexOf("*/", i + 2);
      i = end < 0 ? text.length : end + 1;
    }
  }
  return count;
}
