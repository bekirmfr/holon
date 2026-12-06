// Pure helpers for saved flow documents. Like diagnostics.ts, this imports only TYPES from
// ./holon, so it can be tested without loading the wasm package.

import type { WUnit } from "./holon";

// Every hash reachable from `roots` (children, plus a `map`/`fold` `fn` param, the same closure
// stageClosure walks), each listed once, children before the units that reference them. A saved
// flow carries these units' preimages: a grouped composite exists only in the in-memory
// Evaluator, so without them a reopened flow references hashes nothing can resolve.
// `less`: hashes left out with all they reach (what whoever asks holds already).
export function closureOf(roots: string[], getUnit: (hash: string) => WUnit, less?: ReadonlySet<string>): string[] {
  const seen = new Set<string>();
  const order: string[] = [];
  const visit = (hash: string) => {
    if (seen.has(hash) || less?.has(hash)) return;
    seen.add(hash);
    const unit = getUnit(hash);
    if (unit.body.kind === "Composite") unit.body.children.forEach(visit);
    // A `map`'s function is its hash; a family's `fn` (`math`'s "sin") is a name.
    const fn = (unit.params ?? []).find((p) => p.kind === "Frozen" && p.name === "fn");
    if (fn && fn.kind === "Frozen" && /^[0-9a-f]{64}$/.test(fn.value)) visit(fn.value);
    order.push(hash);
  };
  roots.forEach(visit);
  return order;
}

// What a projection depends on: each node's id and data (primitive, params, ports, composite
// hash) and each wire's endpoints. Positions, selection and drag state are left out, so moving a
// node keeps a projection current; any edit that could change what it computes does not.
export function structuralKey(
  nodes: { id: string; data: unknown }[],
  edges: { source: string; sourceHandle?: string | null; target: string; targetHandle?: string | null }[],
): string {
  // Asked several times for one canvas (what is unsaved, what the text stands for, what a
  // projection read): the last answer is kept, for the same two lists.
  // Kept too across a move, a selection or a measurement: the lists are new, their nodes' ids
  // and data and their wires the same ones. The very same string is answered then, which a
  // comparison (a hook's, of megabytes on a large canvas) settles without reading it.
  if (lastKey && sameStructure(lastKey.nodes, nodes) && sameWires(lastKey.edges, edges)) {
    lastKey.nodes = nodes;
    lastKey.edges = edges;
    return lastKey.key;
  }
  // The same string as JSON.stringify([ns, es]) of the sorted pairs, written piece by piece: a
  // node's data is written once for as long as the node keeps it (a move or a selection makes a
  // new node around the same data), and a wire once and not at each comparison of the sort.
  const ns = nodes.map((n) => [n.id, n.data] as const).sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0));
  const es = edges.map((e) => JSON.stringify([e.source, e.sourceHandle ?? null, e.target, e.targetHandle ?? null])).sort();
  const built = `[[${ns.map(([id, data]) => `[${JSON.stringify(id)},${written(data)}]`).join(",")}],[${es.join(",")}]]`;
  // A canvas made anew with the same structure (a text compiled again after a change to a
  // comment): the string already held is answered, compared with this one once, here.
  const key = lastKey && lastKey.key === built ? lastKey.key : built;
  lastKey = { nodes, edges, key };
  return key;
}

type KeyNodes = Parameters<typeof structuralKey>[0];
type KeyEdges = Parameters<typeof structuralKey>[1];
let lastKey: { nodes: KeyNodes; edges: KeyEdges; key: string } | null = null;
function sameStructure(a: KeyNodes, b: KeyNodes): boolean {
  if (a === b) return true;
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i++) if (a[i] !== b[i] && (a[i].id !== b[i].id || a[i].data !== b[i].data)) return false;
  return true;
}
function sameWires(a: KeyEdges, b: KeyEdges): boolean {
  if (a === b) return true;
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i++) {
    const x = a[i];
    const y = b[i];
    if (x !== y && (x.source !== y.source || x.target !== y.target || (x.sourceHandle ?? null) !== (y.sourceHandle ?? null) || (x.targetHandle ?? null) !== (y.targetHandle ?? null))) return false;
  }
  return true;
}
const writtenOf = new WeakMap<object, string>();
/** `data` as JSON.stringify writes it inside an array (what it leaves out is written `null`). */
function written(data: unknown): string {
  if (typeof data !== "object" || data === null) return JSON.stringify(data) ?? "null";
  let s = writtenOf.get(data);
  if (s === undefined) {
    s = JSON.stringify(data) ?? "null";
    writtenOf.set(data, s);
  }
  return s;
}

// What saving a flow would record: the structure plus each node's position. Selection, drag
// state and React Flow's own measurements are left out, so only a real change marks the canvas
// as unsaved.
export function documentKey(
  nodes: { id: string; data: unknown; position: { x: number; y: number } }[],
  edges: Parameters<typeof structuralKey>[1],
): string {
  // The same string as JSON.stringify([structuralKey(nodes, edges), positions]), kept while the
  // structure is the same and no node has moved (a selection or a measurement makes new lists),
  // and the structure written into it once, not at every move.
  const structure = structuralKey(nodes, edges);
  if (lastDocument && lastDocument.structure === structure && samePlaces(lastDocument.nodes, nodes)) {
    lastDocument.nodes = nodes;
    return lastDocument.key;
  }
  const positions = nodes
    .map((n) => [n.id, n.position.x, n.position.y] as const)
    .sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0));
  const quoted = lastDocument && lastDocument.structure === structure ? lastDocument.quoted : JSON.stringify(structure);
  const key = `[${quoted},${JSON.stringify(positions)}]`;
  lastDocument = { structure, quoted, nodes, key };
  return key;
}

type PlacedNodes = Parameters<typeof documentKey>[0];
let lastDocument: { structure: string; quoted: string; nodes: PlacedNodes; key: string } | null = null;
function samePlaces(a: PlacedNodes, b: PlacedNodes): boolean {
  if (a === b) return true;
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i++) {
    if (a[i] !== b[i] && (a[i].id !== b[i].id || a[i].position.x !== b[i].position.x || a[i].position.y !== b[i].position.y)) return false;
  }
  return true;
}

export function toHex(bytes: Uint8Array): string {
  return Array.from(bytes, (b) => b.toString(16).padStart(2, "0")).join("");
}

export function fromHex(hex: string): Uint8Array {
  if (hex.length % 2 !== 0 || /[^0-9a-f]/i.test(hex)) throw new Error("not a hex string");
  const out = new Uint8Array(hex.length / 2);
  for (let i = 0; i < out.length; i++) out[i] = parseInt(hex.slice(i * 2, i * 2 + 2), 16);
  return out;
}
