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

/** MurmurHash3's x86 128-bit function, seed 0, over a string's UTF-16 code units taken as
 *  little-endian bytes (two to a 32-bit word, the first in the low half): 32 hex characters
 *  (h1 to h4). Checked against the function's published check value (flowDoc.test.ts). Two
 *  different strings come out alike by accident with a chance of about 1 in 2^128 per pair
 *  (about 3 in 10^39). It is not a cryptographic hash: someone who meant to could make a flow
 *  whose key is another flow's on the same page (a flow imported from them, say), and then a
 *  save or deploy of one could be handed the other's code. */
export function digest128(s: string): string {
  const c1 = 0x239b961b;
  const c2 = 0xab0e9789;
  const c3 = 0x38b34ae5;
  const c4 = 0xa1e38b93;
  const rotl = (x: number, r: number) => (x << r) | (x >>> (32 - r));
  const word = (i: number) => (i < s.length ? s.charCodeAt(i) : 0) | ((i + 1 < s.length ? s.charCodeAt(i + 1) : 0) << 16);
  let h1 = 0;
  let h2 = 0;
  let h3 = 0;
  let h4 = 0;
  const blocks = s.length >>> 3;
  for (let b = 0; b < blocks; b++) {
    const i = b * 8;
    let k1 = s.charCodeAt(i) | (s.charCodeAt(i + 1) << 16);
    let k2 = s.charCodeAt(i + 2) | (s.charCodeAt(i + 3) << 16);
    let k3 = s.charCodeAt(i + 4) | (s.charCodeAt(i + 5) << 16);
    let k4 = s.charCodeAt(i + 6) | (s.charCodeAt(i + 7) << 16);
    k1 = Math.imul(rotl(Math.imul(k1, c1), 15), c2);
    h1 ^= k1;
    h1 = rotl(h1, 19);
    h1 = (h1 + h2) | 0;
    h1 = (Math.imul(h1, 5) + 0x561ccd1b) | 0;
    k2 = Math.imul(rotl(Math.imul(k2, c2), 16), c3);
    h2 ^= k2;
    h2 = rotl(h2, 17);
    h2 = (h2 + h3) | 0;
    h2 = (Math.imul(h2, 5) + 0x0bcaa747) | 0;
    k3 = Math.imul(rotl(Math.imul(k3, c3), 17), c4);
    h3 ^= k3;
    h3 = rotl(h3, 15);
    h3 = (h3 + h4) | 0;
    h3 = (Math.imul(h3, 5) + 0x96cd1c35) | 0;
    k4 = Math.imul(rotl(Math.imul(k4, c4), 18), c1);
    h4 ^= k4;
    h4 = rotl(h4, 13);
    h4 = (h4 + h1) | 0;
    h4 = (Math.imul(h4, 5) + 0x32ac3b17) | 0;
  }
  // The tail: up to seven code units (fourteen bytes), in up to four words.
  const t = blocks * 8;
  const left = s.length - t;
  if (left > 6) h4 ^= Math.imul(rotl(Math.imul(word(t + 6), c4), 18), c1);
  if (left > 4) h3 ^= Math.imul(rotl(Math.imul(word(t + 4), c3), 17), c4);
  if (left > 2) h2 ^= Math.imul(rotl(Math.imul(word(t + 2), c2), 16), c3);
  if (left > 0) h1 ^= Math.imul(rotl(Math.imul(word(t), c1), 15), c2);
  const bytes = s.length * 2;
  h1 ^= bytes;
  h2 ^= bytes;
  h3 ^= bytes;
  h4 ^= bytes;
  h1 = (h1 + h2 + h3 + h4) | 0;
  h2 = (h2 + h1) | 0;
  h3 = (h3 + h1) | 0;
  h4 = (h4 + h1) | 0;
  const fmix = (h: number) => {
    h ^= h >>> 16;
    h = Math.imul(h, 0x85ebca6b);
    h ^= h >>> 13;
    h = Math.imul(h, 0xc2b2ae35);
    return h ^ (h >>> 16);
  };
  h1 = fmix(h1);
  h2 = fmix(h2);
  h3 = fmix(h3);
  h4 = fmix(h4);
  h1 = (h1 + h2 + h3 + h4) | 0;
  h2 = (h2 + h1) | 0;
  h3 = (h3 + h1) | 0;
  h4 = (h4 + h1) | 0;
  return [h1, h2, h3, h4].map((h) => (h >>> 0).toString(16).padStart(8, "0")).join("");
}

/** Each node's data digested once, for as long as the node keeps that data object (data is
 *  never changed in place: a change makes a new object, as `written` already counts on). */
const digestOfData = new WeakMap<object, string>();
function dataDigest(data: unknown): string {
  if (typeof data !== "object" || data === null) return digest128(JSON.stringify(data) ?? "null");
  let d = digestOfData.get(data);
  if (d === undefined) {
    // The string the canvas's key holds already, else written for this once and not kept.
    d = digest128(writtenOf.get(data) ?? JSON.stringify(data) ?? "null");
    digestOfData.set(data, d);
  }
  return d;
}

/** A writing's key (holonText.ts's writtenState says what goes in it and why): `rest` (the
 *  name, settings and names, as one JSON text), then the nodes in the list's order (each id and
 *  its data's digest), then the wires in the list's order (ends and handles), digested as one.
 *  One pass over the lists: a node's data is digested again only when it changed. */
export function writingKey(
  rest: string,
  nodes: { id: string; data: unknown }[],
  edges: { source: string; sourceHandle?: string | null; target: string; targetHandle?: string | null }[],
): string {
  const parts: string[] = [rest];
  for (const n of nodes) parts.push(JSON.stringify(n.id) + dataDigest(n.data));
  // Between the two lists: no node's part is empty.
  parts.push("");
  for (const e of edges) parts.push(JSON.stringify([e.source, e.sourceHandle ?? null, e.target, e.targetHandle ?? null]));
  // JSON escapes every control character, so the separator is in no part.
  return digest128(parts.join("\u0000"));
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
