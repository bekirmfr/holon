// A flow as text (`NAME.holon.ts`, docs/LANGUAGE.md): written and read in any editor, diffed,
// reviewed, kept in git, and compiled through the same builder as the samples, against the live
// catalog, so a flow written here and the same flow drawn on the canvas are the same unit. The
// language (reading, lowering, printing) is holon-author's (crates/holon-author/src/lang/),
// through the wasm bridge: the same code the command line runs.

import { compile_holon, holon_complete, holon_format, holon_graph, holon_highlight, holon_hover, holon_mistakes, holon_usage } from "../wasm/holon_wasm.js";
import { documentUnits, knownNames, restoreDocument } from "./docUnits";
import { checkedNow, compiledNow, mapped, requestChecked, requestPrinted, type Asked, type CompiledBad, type CompiledOk, type Handle } from "./compiler";
import { writingKey } from "./flowDoc";
import type { Evaluator } from "./holon";
import type { FlowDocument } from "./server";
import { restoreUnits } from "./docUnits";
import { sameGraph, type Graph } from "./textSync";

/** A text that can't be read or built, and where (1-based line and column) it says why. */
export class HolonTextError extends Error {
  constructor(
    public line: number,
    public col: number,
    message: string,
  ) {
    super(`line ${line}, column ${col}: ${message}`);
  }
}

/** Where a node is written in a text: UTF-16 offsets, as CodeMirror counts them. */
export type TextRange = { from: number; to: number };

/** A flow's text as a flow document (and its name); its holons' units are put into `ev`. Errors
 *  say the line and column. `names`: each top-level node's name in the text, by its id in the
 *  document (a binding's, or a `node` statement's); `lines`: the line (1-based) each is written
 *  on; `spans`: the range each is written over (docs/L4s/text-graph-link-L4.md). */
/** The names a text binds, by the id of the canvas node each stands for: what a deploy keeps as
 *  the document's `bindings`, so a run explains as the text reads (`key = req.headers[…]`, not
 *  `lookup_2 = …`). Null when the text doesn't compile, or isn't this canvas: then nothing is named
 *  rather than something misnamed. */
export function bindingsOf(source: string, canvas: Graph, ev: Evaluator): Record<string, string> | null {
  let compiled: ReturnType<typeof compileHolon>;
  try {
    compiled = compileHolon(source, ev);
  } catch {
    return null;
  }
  const toCanvas = sameGraph({ nodes: compiled.doc.nodes, edges: compiled.doc.edges } as Graph, canvas);
  const bindings: Record<string, string> = {};
  for (const [id, name] of compiled.names) {
    const on = toCanvas.get(id);
    if (on !== undefined) bindings[on] = name;
  }
  return Object.keys(bindings).length > 0 ? bindings : null;
}

/** {@link bindingsOf}, from the compile the page already keeps of `source` (it was compiled to
 *  become the canvas), or one made off the page's thread: a deploy compiled a very large flow
 *  again for its names, on the page. */
export async function bindingsOfLater(source: string, canvas: Graph, ev: Evaluator, asked: Asked = {}): Promise<Record<string, string> | null> {
  let c: CompiledOk | CompiledBad;
  try {
    // What a deploy sends: from a text that is taken, never from its steps alone.
    c = checkedNow(source) ?? (await requestChecked(source, null, asked).promise);
  } catch {
    return null;
  }
  if (!c.ok) return null;
  restoreUnits(c.doc, ev);
  const toCanvas = sameGraph({ nodes: c.doc.nodes, edges: c.doc.edges } as Graph, canvas);
  const bindings: Record<string, string> = {};
  for (const [id, name] of Object.entries(c.names)) {
    const on = toCanvas.get(id);
    if (on !== undefined) bindings[on] = name;
  }
  return Object.keys(bindings).length > 0 ? bindings : null;
}

export function compileHolon(
  text: string,
  ev: Evaluator,
): { name: string | null; doc: FlowDocument; names: Map<string, string>; lines: Map<string, number>; spans: Map<string, TextRange> } {
  let compiled: { name: string | null; doc: FlowDocument; names: Record<string, string>; lines?: Record<string, number>; spans?: Record<string, [number, number]> };
  try {
    compiled = compile_holon(text);
  } catch (e) {
    const message = e instanceof Error ? e.message : String(e);
    const m = /^(\d+):(\d+): ([\s\S]*)$/.exec(message);
    throw m ? new HolonTextError(Number(m[1]), Number(m[2]), m[3]) : e;
  }
  restoreUnits(compiled.doc, ev);
  return {
    name: compiled.name,
    doc: compiled.doc,
    names: new Map(Object.entries(compiled.names)),
    lines: new Map(Object.entries(compiled.lines ?? {})),
    spans: new Map(Object.entries(compiled.spans ?? {}).map(([id, [from, to]]) => [id, { from, to }])),
  };
}

/** What {@link compileHolon} gives beside the document, from a text compiled in the background
 *  (compiler.ts): each node's name, line and range by id. Made once per compile. */
export type CompiledParts = { names: Map<string, string>; lines: Map<string, number>; spans: Map<string, TextRange> };
const parts = new WeakMap<CompiledOk, CompiledParts>();
export function compiledParts(c: CompiledOk): CompiledParts {
  let p = parts.get(c);
  if (!p) {
    p = {
      names: new Map(Object.entries(c.names)),
      lines: new Map(Object.entries(c.lines ?? {})),
      spans: new Map(Object.entries(c.spans ?? {}).map(([id, [from, to]]) => [id, { from, to }])),
    };
    parts.set(c, p);
  }
  return p;
}

/** The mistake a background compile stopped at, as {@link compileHolon} throws it. */
export function holonErrorOf(c: CompiledBad): Error {
  const m = /^(\d+):(\d+): ([\s\S]*)$/.exec(c.error);
  return m ? new HolonTextError(Number(m[1]), Number(m[2]), m[3]) : new Error(c.error);
}

type Printable = Pick<FlowDocument, "nodes" | "edges"> & Partial<FlowDocument>;

/** A kept flow's document as text, wherever one is shown (a review, a diff, a tab opened): the
 *  text it was kept as, which its canvas is compiled from (keptFlow.ts), so it is the code that
 *  runs. Throws for a canvas that keeps none. */
export function documentText(name: string | null, doc: Printable): string {
  if (typeof doc.source !== "string") throw new Error(`${name ?? "this flow"} keeps no text`);
  return doc.source;
}

/** The text a document stands for: a kept flow's, which its canvas is compiled from; null when it
 *  has none. */
export function sourceOf(_name: string | null, doc: Printable): string | null {
  return typeof doc.source === "string" && doc.source.length > 0 ? doc.source : null;
}

/** The name a tab's text is printed under: the tab's, else the one its text says. An unnamed
 *  draft's `flow("…")` stays as written when the canvas or the settings write the text again. */
export function printedName(name: string | null, text: string | null, ev: Evaluator): string | null {
  if (name !== null || text === null) return name;
  try {
    return compileHolon(text, ev).name;
  } catch {
    return null;
  }
}

/** {@link printedName} without compiling for it: the name the text's compile said, where that
 *  compile is kept (it was compiled to become the tab's text), else none. */
export function printedNameKept(name: string | null, text: string | null): string | null {
  if (name !== null || text === null) return name;
  const c = compiledNow(text);
  return c?.ok ? c.name : null;
}

/** {@link printHolon}, written off the page's thread (compiler.ts). The worker has no units of
 *  its own: the canvas's composites' go with it, as a save carries them. */
export function printLater(name: string | null, doc: Printable, ev: Evaluator, bindings?: Map<string, string>, asked: Asked = {}): Handle<string> {
  // One writing per canvas state, whoever asks: the text is the one written with its lines
  // (print.rs's `print` is `print_lines`'s text), so both askers share it.
  if (!bindings) return mapped(printLinesLater(name, doc, ev, asked), (said) => said.text);
  restoreDocument(doc, ev);
  const named = Object.fromEntries(bindings);
  return requestPrinted(name, () => withUnits(doc, ev), knownNames(), named, () => ev.print_holon(name ?? undefined, doc, knownNames(), named), { ...asked, state: writtenState(name, doc, named) });
}

/** The key a writing of a canvas is kept and shared under: everything the printer reads, and
 *  nothing else (traced 2026-12-08 through print.rs's print_lines, read_back, same_actions,
 *  same_flow, routes.rs and flow.rs):
 *  - the flow's name (none and "" alike), the node names given, the names known on the page;
 *  - the document's names of holons (merged into the known ones: text.rs's restore);
 *  - of the settings: the port, the optional consents, the limits, browsers, tags, taint and
 *    never_keep. All of `limits` (the printer reads most of them; its list is the server's
 *    LIMIT_NAMES, not copied here, so a name it skips costs a writing shared less, never a
 *    wrong one);
 *  - the nodes in the list's order (handlers are written in the order of their first node:
 *    print.rs `first`; statements' ties) with each node's id and data;
 *  - the wires in the list's order (a block's wires by their place in the list; the last wire
 *    into an input, the first out of one), each by its ends and handles.
 *  Not in it, not read: positions, a node's type and own fields (selected, measured), a wire's
 *  id and own fields, the viewport. Not in it, and covered otherwise: the units carried (each
 *  named by its hash in a node's data, and a canvas whose units the page lacks is never sent:
 *  withUnits throws first); the modules and the printer itself, which are the build's
 *  (compiler.ts forgets what is kept when another build answers).
 *  A digest (flowDoc.ts's writingKey, 128 bits): two states alike by accident hand one the
 *  other's code, in a save or a deploy too; the chance is about 1 in 2^128 a pair. */
export function writtenState(name: string | null, doc: Printable, named: Record<string, string> | null): string {
  const s = doc.server;
  const settings = s === undefined ? null : [s.port, s.requirements?.optional ?? null, s.requirements?.limits ?? null, s.browsers ?? null, s.tags ?? null, s.taint ?? null, s.never_keep ?? null];
  const rest = JSON.stringify([name || "", named, knownNames(), doc.names ?? null, settings]);
  return writingKey(rest, doc.nodes as { id: string; data: unknown }[], doc.edges as Parameters<typeof writingKey>[2]);
}

/** The canvas with its composites' units, for the worker to print it by. */
export function withUnits(doc: Printable, ev: Evaluator): unknown {
  const roots = new Set<string>();
  for (const n of doc.nodes as { data?: { body?: { hash?: unknown }; params?: { kind?: string; name?: string; value?: unknown }[] } }[]) {
    if (typeof n?.data?.body?.hash === "string") roots.add(n.data.body.hash);
    // A list method's function is named by its hash in the node's `fn` (flowDoc.ts's closureOf
    // follows the same inside a unit); a family's `fn` (`math`'s "sin") is a name.
    for (const p of n?.data?.params ?? []) if (p.kind === "Frozen" && p.name === "fn" && typeof p.value === "string" && /^[0-9a-f]{64}$/.test(p.value)) roots.add(p.value);
  }
  const { units, modules } = documentUnits([...roots], ev);
  return { ...doc, units: [...(doc.units ?? []), ...units], modules: [...(doc.modules ?? []), ...(modules ?? [])] };
}

/** {@link printHolonLines}, written off the page's thread. */
export function printLinesLater(name: string | null, doc: Printable, ev: Evaluator, asked: Asked = {}): Handle<{ text: string; lines: Record<string, number> }> {
  restoreDocument(doc, ev);
  return requestPrinted(name, () => withUnits(doc, ev), knownNames(), null, () => ev.print_holon_lines(name ?? undefined, doc, knownNames(), undefined) as { text: string; lines: Record<string, number> }, { ...asked, lines: true, state: writtenState(name, doc, null) });
}

/** A flow document as its text: its settings, its holons (each with its boundary given, so it
 *  compiles back to the same unit), its handlers. Positions
 *  are not part of a program. `bindings` names top-level nodes (from `compileHolon`), so a text
 *  imported and exported keeps its names. */
export function printHolon(name: string | null, doc: Printable, ev: Evaluator, bindings?: Map<string, string>): string {
  restoreDocument(doc, ev);
  return ev.print_holon(name ?? undefined, doc, knownNames(), bindings ? Object.fromEntries(bindings) : undefined);
}

/** `printHolon`, and the line (1-based) each top-level node is written on, by id: an inline
 *  node's is its consumer's statement, a route's request node's is the route header. */
export function printHolonLines(name: string | null, doc: Printable, ev: Evaluator, bindings?: Map<string, string>): { text: string; lines: Map<string, number> } {
  restoreDocument(doc, ev);
  const printed: { text: string; lines: Record<string, number> } = ev.print_holon_lines(name ?? undefined, doc, knownNames(), bindings ? Object.fromEntries(bindings) : undefined);
  return { text: printed.text, lines: new Map(Object.entries(printed.lines)) };
}

/** The line of `nodeId` in the flow's text, and the text of that line, for the Inspector: null
 *  when the flow can't be printed (an unfinished canvas, say). */
export function sourceLineOf(nodeId: string, name: string | null, doc: Printable, ev: Evaluator): { line: number; text: string } | null {
  try {
    const { text, lines } = printHolonLines(name, doc, ev);
    const line = lines.get(nodeId);
    if (!line) return null;
    return { line, text: text.split("\n")[line - 1] ?? "" };
  } catch {
    return null;
  }
}

// ── What an editor asks of a text (the text pane; holon-author's editing.rs, as `holon lsp`
// answers it). Positions are UTF-16 offsets into the whole text, as the editor counts them; the
// bridge converts them to the language's lines and columns.

/** A stretch of the text: from an offset to an exclusive end. */
export type Stretch = { from: number; to: number };

/** The text's mistakes, as `holon check` says them. */
export const textMistakes = (text: string): (Stretch & { message: string })[] => holon_mistakes(text);

/** What the word at `offset` is (markdown), or null. */
export const textHover = (text: string, offset: number): (Stretch & { text: string }) | null => holon_hover(text, offset) ?? null;

/** What the Inspector says of a name beside its hover (holon-author's usage.rs): the forms it is
 *  written in, each with what the language reference says it means, and a sample's lines using it. */
export type Usage = { forms: [string, string][]; example: { sample: string; lines: string[] } | null };
export const textUsage = (text: string, offset: number): Usage | null => holon_usage(text, offset) ?? null;

/** The name at the cursor, or just before it (one being typed ends where the cursor is), for the
 *  Inspector: the word, its hover and its usage; null where there is no name. */
export type Inspected = { word: string; hover: string; usage: Usage | null };
export function inspectAt(text: string, offset: number): Inspected | null {
  for (const at of [offset, offset - 1]) {
    if (at < 0) continue;
    const h = textHover(text, at);
    if (h) return { word: text.slice(h.from, h.to), hover: h.text, usage: textUsage(text, at) };
  }
  return null;
}

/** What may be written at `offset`, starting with the word typed before it. */
export const textCompletions = (
  text: string,
  offset: number,
): { label: string; kind: "keyword" | "function" | "variable" | "module" | "member"; detail: string; doc: string | null }[] => holon_complete(text, offset);

/** The text as `holon fmt` writes it; throws why it can't be. */
export const textFormatted = (text: string): string => holon_format(text);

/** The text's colours, in order: each stretch with what it is (editing.rs's `Class`, lowercase). */
export const textColours = (text: string): (Stretch & { class: string })[] => holon_highlight(text);

// ── A flow by its statements (holon-author's graph.rs, as `holon editor` draws it; web-console-L4.md
// §4): one band per trigger, each a row per statement, with the wires between them. The terminal
// and the web read the same function, so they can't draw a flow differently.

/** What a statement does, as its colour says: computes, reads or writes the flow's data, calls
 *  outside, answers, or waits (for people to approve it, or for an event). */
export type RowKind = "compute" | "data" | "outside" | "answer" | "waits";

/** A placed node, as a statement's detail: its name, its leaf, its params as set, and what feeds
 *  each input (`account.out`). */
export type GraphPart = { name: string; leaf: string; params: [string, string][]; inputs: [string, string][] };

/** A place in the text: 1-based line and column (in characters). */
export type TextPos = { line: number; col: number };

/** A statement (or, with every node, a node), or its band's trigger. */
export type GraphRow = {
  /** Its first and last line, 1-based. */
  line: number;
  last: number;
  /** Its binding, `state.n`, `return`, what it calls. */
  name: string;
  /** What its outermost nodes are (`db_one`), or the trigger's. */
  does: string;
  /** Its first line, trimmed. */
  text: string;
  /** Where the text says it, to put the cursor on when the row is picked; `at` is the same as
   *  offsets. */
  mark: { start: TextPos; end: TextPos };
  at: Stretch;
  /** The band's trigger: it heads the band. */
  head: boolean;
  /** It acts on the world, not only computes. */
  effect: boolean;
  kind: RowKind;
  /** The status it answers when its value is absent, where the text says one (`?? status(404)`). */
  fallback: string | null;
  /** The rows of its band it takes from, by index (only earlier ones). */
  from: number[];
  /** What it takes from outside its band, by name. */
  outside: string[];
  parts: GraphPart[];
};

/** One trigger and the statements it runs. */
export type GraphBand = { title: string; rows: GraphRow[] };

/** A flow by its statements, and how many nodes it has in all. */
export type FlowGraph = { bands: GraphBand[]; nodes: number };

/** The text's statement graph (`every`: each node a row of its own); throws why it has none. */
export const holonGraph = (text: string, every = false): FlowGraph => holon_graph(text, every);
