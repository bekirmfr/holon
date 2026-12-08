// The code pane and the graph, over any sequence of events on three tabs: three promises, checked
// after every event from outside the pane's own bookkeeping.
//
// Guards (the promises):
// 1. code older than its graph never takes an edit: not in any render, not by any key;
// 2. a locked side always has something in flight or a way out shown. A locked graph: something
//    in flight, or a button, or code that can be edited with a sentence saying what to do. Locked
//    code: something in flight, or a button. And what is said is true of the tab shown;
// 3. no edit of either side vanishes without a word: typed code stays in its pane until it is
//    taken or let go by the person; a graph changes only by the person's own change or by typed
//    code taken.
//
// The oracle reads only what each tab holds (its flow.text, its graph), what waits in the fake
// worker for that tab (each request is marked, here, with the tab shown when it was posted) and
// what the person did (this file's own record). Never the hook's own flags for what the state
// IS: a rule copied from the code passes with the code's fault (the review of 2026-12-07: the
// watcher that used `locked` to decide what "older" meant). What the pane SHOWS (locked, the
// buttons, read-only, the sentence) is read from the hook, as the page draws it: that is what
// is being checked.
//
// Not driven here, and why: the real CodeMirror (its undo, its read-only: jsdom lays out no
// editor; seen by hand); closing a tab (to the pane a tab closed is a tab left; the list of
// tabs is useTabs's); the composite window (lockedGraph.test.tsx drives the real one); an
// exception while typed code's steps are laid over the graph (it needs a compiler answer no real
// compiler gives). Not counted: the same request asked twice (the compiler answers one request
// per key; a count here would be of the hook's calls, not of work done).
//
// Why: four faults of one shape in a row (2026-12-07/08): a value the pane kept once while it was
// true of one tab only, or a flag an effect set a render late. Each was found by reading, after
// its own rows passed. A row per fault holds that fault; this holds the class.
//
// If it fails: the message names the seed and the events so far. Run that seed alone with
// HOLON_MODEL_SEED=<seed>.

import { readFileSync } from "node:fs";
import { join } from "node:path";
import { act, useCallback, useLayoutEffect, useRef, useState } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import type { Edge } from "@xyflow/react";
import { Evaluator, check_text, compile_checked, compile_steps, initSync } from "../wasm/holon_wasm.js";
import type { WorkerAsk, WorkerSaid } from "./compileWorker";
import type { PrimitiveNodeType } from "./PrimitiveNode";
import { structuralKey } from "./flowDoc";
import { WORDS } from "./compilingWords";
import { buildSample, samples } from "./samples";
import { syncKeyOf, tabFromDocument, type FlowMeta, type TextState } from "./tabs";
import type { useTextPane as UseTextPane } from "./useTextPane";

const WASM = new WebAssembly.Module(readFileSync(join(process.cwd(), "wasm", "holon_wasm_bg.wasm")));
initSync({ module: WASM });
vi.setConfig({ testTimeout: 120_000 });
beforeAll(async () => {
  (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
  await import("./useTextPane");
}, 120_000);

type Sent = { id: number; ask: WorkerAsk; tab?: number };
class FakeWorker {
  static all: FakeWorker[] = [];
  /** The tab shown: whose request a message posted now is. */
  static shown = 1;
  onmessage: ((e: { data: WorkerSaid }) => void) | null = null;
  onerror: ((e: unknown) => void) | null = null;
  waiting: Sent[] = [];
  ended = false;
  constructor() {
    FakeWorker.all.push(this);
  }
  postMessage(m: Sent) {
    this.waiting.push({ ...m, tab: FakeWorker.shown });
  }
  terminate() {
    this.ended = true;
    this.waiting = [];
  }
}
function answerOf(ask: WorkerAsk): unknown {
  if (ask.op === "compile") return compile_steps(ask.input);
  if (ask.op === "check") return check_text(ask.input);
  if (ask.op === "whole") return compile_checked(ask.input);
  if (ask.op === "print") {
    const ev = new Evaluator();
    try {
      return ask.lines ? ev.print_holon_lines(ask.name ?? undefined, JSON.parse(ask.doc), ask.names, ask.bindings ?? undefined) : ev.print_holon(ask.name ?? undefined, JSON.parse(ask.doc), ask.names, ask.bindings ?? undefined);
    } finally {
      ev.free();
    }
  }
  throw new Error(`not answered here: ${ask.op}`);
}
const tick = (ms = 5) => new Promise((r) => setTimeout(r, ms));
const live = () => FakeWorker.all.filter((w) => !w.ended && w.waiting.length > 0);
/** What waits in the fake worker: all that is in flight, as the page's compiler sees it. */
const waitingOps = () => live().map((w) => w.waiting[0].ask.op);
/** The worker says what it has to say of the first request it holds: its answer, or a failure. */
function says(w: FakeWorker, fail: boolean) {
  const m = w.waiting.shift()!;
  if (fail) return w.onmessage?.({ data: { id: m.id, ok: false, error: "unreachable", ms: 1, fatal: true } });
  try {
    w.onmessage?.({ data: { id: m.id, ok: true, value: answerOf(m.ask), ms: 1, build: "one" } });
  } catch (e) {
    w.onmessage?.({ data: { id: m.id, ok: false, error: e instanceof Error ? e.message : String(e), ms: 1, build: "one", verdict: m.ask.op === "print" && e instanceof Error && e.constructor === Error } });
  }
}
/** The n-th worker with something waiting answers it, or fails on it. */
async function meet(n: number, fail: boolean) {
  await act(async () => {
    await tick();
    const ws = live();
    if (ws.length > 0) says(ws[n % ws.length], fail);
    await tick();
  });
}
/** The same, read by the page at once and not in a task of its own (compiler.ts hands an answer
 *  on through a MessageChannel): for an answer that lands at a chosen moment. */
function saysNow(w: FakeWorker) {
  const real = globalThis.MessageChannel;
  class Now {
    port1: { onmessage: (() => void) | null; close(): void } = { onmessage: null, close: () => undefined };
    port2 = { postMessage: () => this.port1.onmessage?.() };
  }
  (globalThis as { MessageChannel: unknown }).MessageChannel = Now;
  try {
    says(w, false);
  } finally {
    globalThis.MessageChannel = real;
  }
}

const HELLO = samples().find((s) => s.name === "hello-api")!;
const NOTES = samples().find((s) => s.name === "notes-api")!;
/** A unit no page holds: a node of it can't be made ready to be written as code. */
const NO_UNIT = "f".repeat(64);
const unprepared = (h: Held) => h.nodes.some((n) => (n.data.body as { hash?: string }).hash === NO_UNIT);
const LOUDER = 'import { flow, route, uppercase } from "holon"\n\nflow("hello-api", { port: 8101 })\n\nroute.get("/hello/:name", (req) => {\n  return uppercase(`Hello, ${req.params.name}`)\n})\n';
const LOUDEST = LOUDER.replace("Hello,", "HELLO,");
const MISTAKE = 'import { flow, route } from "holon"\n\nflow("hello-api", { port: 8101 })\n\nroute.get("/hello/:name", (req) => nope)\n';
const REFUSED = 'import { action, flow } from "holon"\nimport { go } from "flow:me"\n\nflow("me")\n\nexport const go = action(async (input) => {\n  const r = await go(input)\n  return r\n})\n';
/** A key that lands in a render where the code is older than its graph: never an event's text. */
const KEYED = `${LOUDER}// a key in the render\n`;

// The oracle's own reading of a tab: nothing of the hook's.
const notTaken = (t: TextState) => t.typed && t.value !== null && t.value !== (t.synced ?? "");
type Held = { flow: FlowMeta; nodes: PrimitiveNodeType[]; edges: Edge[] };
const keyOf = (h: Held) => syncKeyOf(h.nodes, h.edges, h.flow.settings, h.flow.name);
/** The code shown is another graph's than the one drawn, and nothing typed waits to be taken. */
const olderOf = (h: Held, viewing: boolean) => !viewing && h.flow.text.open && h.flow.text.key !== keyOf(h) && !notTaken(h.flow.text);

type Pane = ReturnType<typeof UseTextPane>;
/** `typing`: the test's own record of the tabs typed in since they were shown, whose work has not
 *  ended yet. Code typed that equals the code taken last is still typed code being worked on:
 *  it is not "older", whatever its graph is called meanwhile (a save names the flow). */
type Seen = { pane: Pane | null; all: Record<number, Held>; change: ((u: (h: Held) => Held) => void) | null; broke: string[]; gap: (() => void) | null; typing: Record<number, boolean>; fresh: boolean };

function probeOf(useTextPane: typeof UseTextPane) {
  return function Probe({ first, ev, seen, tabId, viewing }: { first: Record<number, Held>; ev: Evaluator; seen: Seen; tabId: number; viewing: boolean }) {
    const [all, setAll] = useState(first);
    const shown = useRef(tabId);
    shown.current = tabId;
    const { flow, nodes, edges } = all[tabId];
    const change = useCallback((u: (h: Held) => Held) => setAll((a) => ({ ...a, [shown.current]: u(a[shown.current]) })), []);
    const setFlow = useCallback((u: (m: FlowMeta) => FlowMeta) => change((h) => ({ ...h, flow: u(h.flow) })), [change]);
    const setEdges = useCallback((es: Edge[]) => change((h) => ({ ...h, edges: es })), [change]);
    const setNodes = useCallback((u: PrimitiveNodeType[] | ((ns: PrimitiveNodeType[]) => PrimitiveNodeType[])) => change((h) => ({ ...h, nodes: typeof u === "function" ? u(h.nodes) : u })), [change]);
    const liveRef = useRef<{ nodes: PrimitiveNodeType[]; edges: Edge[] }>({ nodes, edges });
    liveRef.current = { nodes, edges };
    const idRef = useRef(1000);
    const pane = useTextPane({ flow, setFlow, nodes, edges, canvasKey: structuralKey(nodes, edges), live: liveRef, setNodes, setEdges, ev, idRef, viewing, run: null, onPick: () => undefined, tabId });
    seen.pane = pane;
    seen.all = all;
    seen.change = change;
    // Promise 1, in every render: older code is read only in that very render, and a key that
    // lands in it (before any effect of the pane has run) is not taken.
    const older = olderOf(all[tabId], viewing) && !seen.typing[tabId];
    // In every render, the first of a tab just shown too: a tab that holds nothing typed, and
    // was not typed in since it was shown, is not locked by anything. Another tab's work (even
    // on the very same code) is not this tab's.
    if (!viewing && pane.locked && !notTaken(flow.text) && !seen.typing[tabId]) seen.broke.push(`tab ${tabId}: shown locked ("${pane.pane.status}") while it holds nothing typed and nothing was typed in it`);
    if (!viewing && (pane.behind || pane.checking || pane.held) && !notTaken(flow.text) && !seen.typing[tabId]) seen.broke.push(`tab ${tabId}: shown as worked on or held while it holds nothing typed`);
    // The first drawing of a tab (or of the editing side) just shown: nothing was asked in this
    // stay yet, so nothing is being worked on in it and nothing was refused in it. What another
    // tab left running or was told, even of the very same code (a mistake typed in two tabs is
    // the same text whatever the flow), is not said here: the effect that lets the other tab's
    // work go runs only after this drawing, and the work's own tag is all that keeps it out.
    if (seen.fresh && !viewing && (pane.behind || pane.checking || pane.held)) seen.broke.push(`tab ${tabId}: in its first drawing since shown it says work is going on or was held ("${pane.pane.status}"): nothing was asked in it yet`);
    if (older && !pane.pane.readOnly) seen.broke.push(`tab ${tabId}: code older than its graph was editable in a render`);
    for (const [id, h] of Object.entries(all)) if (h.flow.text.value === KEYED) seen.broke.push(`tab ${id}: a key typed into code older than its graph was taken`);
    useLayoutEffect(() => {
      seen.fresh = false;
      if (older) pane.pane.onEdit(KEYED, false);
      // Drawn, and none of the pane's effects has run yet: what a row wants to happen right here.
      const gap = seen.gap;
      seen.gap = null;
      gap?.();
    });
    return null;
  };
}

let root: Root | null = null;
afterEach(() => {
  act(() => root?.unmount());
  root = null;
  vi.unstubAllGlobals();
});

// A change made on the graph, as the change it makes to the flow's nodes and wires.
const GRAPH: ((h: Held) => { nodes: PrimitiveNodeType[]; edges: Edge[] })[] = [
  // The greeting, toggled: a graph that can be written as code either way.
  (h) => ({
    nodes: h.nodes.map((n) => (n.data.name === "const" ? { ...n, data: { ...n.data, params: n.data.params.map((p) => (p.kind === "Frozen" && p.name === "value" ? { ...p, value: p.value === '"Hi, "' ? '"Hello, "' : '"Hi, "' } : p)) } } : n)),
    edges: h.edges,
  }),
  // A wire deleted.
  (h) => ({ nodes: h.nodes, edges: h.edges.slice(1) }),
  // A node deleted, with its wires.
  (h) => (h.nodes.length < 2 ? h : { nodes: h.nodes.slice(1), edges: h.edges.filter((e) => e.source !== h.nodes[0].id && e.target !== h.nodes[0].id) }),
  // A node moved: the same graph to the code, another place on the screen.
  (h) => ({ nodes: h.nodes.map((n, i) => (i === 0 ? { ...n, position: { x: n.position.x + 400, y: n.position.y + 400 } } : n)), edges: h.edges }),
  // A composite whose unit the page does not hold: the graph can't be made ready to be written.
  (h) => (unprepared(h) ? h : { nodes: [...h.nodes, { ...h.nodes[0], id: "no-unit", data: { ...h.nodes[0].data, name: "inner", body: { kind: "Composite", hash: NO_UNIT }, inputs: [], outputs: [], params: [] } } as unknown as PrimitiveNodeType], edges: h.edges }),
];
const MOVED = 3;
const UNPREPARED = 4;

type Event =
  | { do: "type"; text: "louder" | "loudest" | "mistake" | "refused" | "same" | "note" }
  | { do: "format" }
  | { do: "pause" }
  | { do: "rename" }
  | { do: "settings" }
  /** Another tab shown, and an answer that lands when it is drawn and its effects have not run. */
  | { do: "gap"; to: number; n: number; op?: WorkerAsk["op"] }
  | { do: "answer"; n: number }
  | { do: "fail"; n: number }
  | { do: "graph"; n: number }
  | { do: "undo" }
  | { do: "tab"; to: number }
  | { do: "view" }
  | { do: "toggle" }
  | { do: "back" }
  | { do: "again" }
  | { do: "settle" };
const said = (e: Event) => Object.values(e).join(" ");

/** The editor on three tabs (one sample opened twice, the second time with an empty pane, as of a
 *  graph that can't be written as code; and another sample between them), and the model beside it. */
async function editor(emptyThird = true) {
  const ev = new Evaluator();
  const tabOf = (empty: boolean, sample = HELLO): Held => {
    const t = tabFromDocument(sample.name, buildSample(sample, ev), false, ev);
    const text: TextState = empty ? { open: true, value: null, key: syncKeyOf(t.nodes, t.edges, t.meta.settings, t.meta.name), synced: null, typed: false } : { ...t.meta.text, open: true };
    return { flow: { ...t.meta, text }, nodes: t.nodes, edges: t.edges };
  };
  const first: Record<number, Held> = { 1: tabOf(false), 2: tabOf(false, NOTES), 3: tabOf(emptyThird) };
  FakeWorker.all = [];
  vi.resetModules();
  vi.stubGlobal("Worker", FakeWorker);
  (await import("../wasm/holon_wasm.js")).initSync({ module: WASM });
  const { useTextPane } = await import("./useTextPane");
  const compiler = await import("./compiler");
  expect(compiler.BACKGROUND).toBe(true);
  FakeWorker.shown = 1;
  const Probe = probeOf(useTextPane);
  const seen: Seen = { pane: null, all: first, change: null, broke: [], gap: null, typing: { 1: false, 2: false, 3: false }, fresh: false };
  root = createRoot(document.createElement("div"));
  let shown = 1;
  let viewing = false;
  const probe = () => <Probe first={first} ev={ev} seen={seen} tabId={shown} viewing={viewing} />;
  const show = () => {
    FakeWorker.shown = shown;
    act(() => root!.render(probe()));
  };
  show();

  // The model: what the person did, and so what each tab must still hold.
  // The code typed last in each tab (null once the person let it go), and whether it still waits
  // to be taken.
  const lastTyped: Record<number, string | null> = { 1: null, 2: null, 3: null };
  const waits: Record<number, boolean> = { 1: false, 2: false, 3: false };
  const graphs: Record<number, { nodes: PrimitiveNodeType[]; edges: Edge[] }> = { 1: first[1], 2: first[2], 3: first[3] };
  const undo: Record<number, { nodes: PrimitiveNodeType[]; edges: Edge[] }[]> = { 1: [], 2: [], 3: [] };
  let pausing = false;
  const log: string[] = [];
  // Why a tab's pane is empty, as it was said when it became so (for the graph it was said of).
  const emptyWhy: Record<number, { key: string; why: string } | undefined> = {};
  /** Something is in flight for `tab`: its typing pause runs, a request posted while it was shown
   *  waits in the worker, or a request waits in line behind one (only the tab shown asks). */
  const flyingFor = (tab: number) => {
    const { value: code, synced } = seen.all[tab].flow.text;
    // A request another tab left running is this tab's too when it is for the very same code
    // (the compiler answers one request per code, whoever asks). And so is one for the code its
    // graph stood for last, which typed code is laid over: a request that waited in line is
    // posted, and so marked, under whichever tab is shown by then.
    // And a writing of the very graph this tab holds: one state is written once, whoever asks.
        const { nodes, edges, flow } = seen.all[tab];
        const itsWriting = (a: WorkerAsk) => {
          if (a.op !== "print" || (a.name ?? null) !== (flow.name ?? null)) return false;
          const doc = JSON.parse(a.doc) as { nodes: { id: string; data: unknown }[]; edges: Edge[] };
          return structuralKey(doc.nodes, doc.edges) === structuralKey(nodes, edges);
        };
    const forIts = (a: WorkerAsk) => itsWriting(a) || ((a.op === "compile" || a.op === "check" || a.op === "whole") && (a.input.text === code || a.input.text === synced));
    return (tab === shown && pausing) || live().some((w) => w.waiting[0].tab === tab || forIts(w.waiting[0].ask)) || (tab === shown && compiler.compilerState().waiting > 0);
  };

  const now = () => seen.all[shown];
  const pane = () => seen.pane!;
  /** Everything waited for is answered, pauses included, until nothing is in flight. */
  const settle = async () => {
    for (let i = 0; i < 40; i++) {
      await act(async () => {
        await tick(340);
      });
      pausing = false;
      if (waitingOps().length === 0) return;
      await meet(0, false);
    }
    throw new Error("still something in flight after 40 answers");
  };

  const run = async (e: Event) => {
    log.push(said(e));
    const p = pane();
    if (e.do === "type") {
      if (viewing || !now().flow.text.open) return;
      const t = now().flow.text;
      const text = { louder: LOUDER, loudest: LOUDEST, mistake: MISTAKE, refused: REFUSED, same: t.synced ?? "", note: `${t.value ?? ""}// a note\n` }[e.text];
      const older = olderOf(now(), viewing) && !seen.typing[shown];
      if (!older) seen.typing[shown] = true;
      act(() => p.pane.onEdit(text, false));
      // Promise 1, by the key itself.
      if (older) {
        if (now().flow.text.value !== t.value) seen.broke.push(`tab ${shown}: code older than its graph took what was typed`);
        return;
      }
      lastTyped[shown] = text;
      waits[shown] = true;
      pausing = true;
    } else if (e.do === "format") {
      // Format: the code as it is, handed back as formatted (nothing half typed: no pause).
      const t = now().flow.text;
      if (viewing || !t.open || t.value === null || (olderOf(now(), viewing) && !seen.typing[shown])) return;
      seen.typing[shown] = true;
      act(() => p.pane.onEdit(t.value!, true));
      lastTyped[shown] = t.value;
      waits[shown] = true;
      pausing = false;
    } else if (e.do === "pause") {
      await act(async () => {
        await tick(340);
      });
      pausing = false;
    } else if (e.do === "rename") {
      // A save that names the flow: not an edit of the graph, so the lock does not hold it.
      if (viewing) return;
      act(() => seen.change!((x) => ({ ...x, flow: { ...x.flow, name: x.flow.name?.endsWith("-2") ? x.flow.name.slice(0, -2) : `${x.flow.name}-2` } })));
    } else if (e.do === "settings") {
      // The settings pane writes through the lock (App.tsx's editSettings).
      if (viewing || p.locked) return;
      act(() => seen.change!((x) => ({ ...x, flow: { ...x.flow, settings: { ...x.flow.settings, port: x.flow.settings.port === "8101" ? "8102" : "8101" } } })));
    } else if (e.do === "gap") {
      const to = 1 + (e.to % 3);
      if (to === shown && !viewing) return;
      const ws = live().filter((w) => e.op === undefined || w.waiting[0].ask.op === e.op);
      // The answer is read as the tab is drawn, and the drawing then takes longer than React
      // works in one go (5 ms: scheduler's frame), so the pane's effects run in a later task,
      // after who waited for the answer has been told. Without the wait the effects run in the
      // same task as the drawing, before anyone is told, and the moment is never reached (seen
      // 2026-12-07: the stay's guard in apply's `mine` taken out failed nothing).
      if (ws.length > 0)
        seen.gap = () => {
          saysNow(ws[e.n % ws.length]);
          const from = performance.now();
          while (performance.now() - from < 12);
        };
      seen.typing[shown] = false;
      shown = to;
      viewing = false;
      pausing = false;
      FakeWorker.shown = shown;
      // Not inside act: as in the page, the tab is drawn and its effects run a task later, and
      // the answer is read in between.
      const env = globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean };
      env.IS_REACT_ACT_ENVIRONMENT = false;
      seen.fresh = true;
      root!.render(probe());
      await tick(40);
      env.IS_REACT_ACT_ENVIRONMENT = true;
      seen.gap = null;
    } else if (e.do === "answer") await meet(e.n, false);
    else if (e.do === "fail") await meet(e.n, true);
    else if (e.do === "graph" || e.do === "undo") {
      // The page's own guard (lockedGraph.ts's whenFree): a locked graph takes no change, and the
      // refusal is said. In view nothing is edited.
      if (viewing || p.locked) return;
      const h = now();
      const to = e.do === "graph" ? GRAPH[e.n % GRAPH.length](h) : undo[shown].pop();
      // A graph that can't be made ready takes no further change here but its undo.
      if (e.do === "graph" && unprepared(h)) return;
      if (!to || (to.nodes === h.nodes && to.edges === h.edges)) return;
      if (e.do === "graph") undo[shown].push({ nodes: h.nodes, edges: h.edges });
      act(() => seen.change!((x) => ({ ...x, nodes: to.nodes, edges: to.edges })));
      graphs[shown] = { nodes: to.nodes, edges: to.edges };
    } else if (e.do === "tab") {
      // The tab shown already, shown again: nothing happens.
      if (shown === 1 + (e.to % 3) && !viewing) return;
      seen.typing[shown] = false;
      shown = 1 + (e.to % 3);
      viewing = false;
      pausing = false;
      seen.fresh = true;
      show();
    } else if (e.do === "view") {
      seen.typing[shown] = false;
      viewing = !viewing;
      pausing = false;
      seen.fresh = true;
      show();
    } else if (e.do === "toggle") act(() => p.toggle());
    else if (e.do === "back") {
      const back = p.pane.onBack ?? p.back;
      if (!back) return;
      act(() => back());
      seen.typing[shown] = false;
      lastTyped[shown] = null;
      waits[shown] = false;
    } else if (e.do === "again") {
      const again = p.pane.onRetry ?? (p.held === "failed" ? p.retry : undefined);
      if (again) act(() => again());
    } else await settle();
    await act(async () => {
      await tick();
    });
  };

  /** The three promises, as they stand after an event (and its commit's effects). */
  const check = (e: Event) => {
    const broke = seen.broke;
    // Promise 3: each tab, shown or not.
    for (const id of [1, 2, 3]) {
      const h = seen.all[id];
      const t = h.flow.text;
      // Taken: the code of record is the code typed last.
      const taken = lastTyped[id] !== null && (t.synced ?? "") === lastTyped[id];
      if (h.nodes !== graphs[id].nodes || h.edges !== graphs[id].edges) {
        if (!taken) broke.push(`tab ${id}: its graph changed, by no change of the person's and no typed code taken`);
        graphs[id] = { nodes: h.nodes, edges: h.edges };
        undo[id] = [];
      }
      if (taken) waits[id] = false;
      else if (waits[id] && t.value !== lastTyped[id]) broke.push(`tab ${id}: the code typed is no longer in its pane, and was not taken`);
      // A graph the editor could not make ready to be written is never called written: that is
      // the editor failing, and the code it had stays (older, held, asked again by a button).
      if (unprepared(h) && t.key === keyOf(h)) broke.push(`tab ${id}: a graph that could not be made ready was taken as written (its pane ${t.value === null ? "emptied" : "kept"})`);
    }
    if (viewing) return;
    // Promise 2: the tab shown.
    const p = pane();
    const h = now();
    const t = h.flow.text;
    const flying = flyingFor(shown);
    const untaken = notTaken(t);
    // The work on what was typed here has ended: from now the tab is read by what it holds.
    if (seen.typing[shown] && !flying) seen.typing[shown] = false;
    const older = olderOf(h, viewing) && !seen.typing[shown];
    const status = p.pane.status;
    if (untaken && !p.locked) broke.push(`tab ${shown}: typed code waits to be taken and the graph is free`);
    // A locked graph: something in flight, or a button, or (a mistake with no code to go back
    // to) code that can be edited and a sentence saying to fix it.
    if (p.locked && !flying) {
      const button = p.held === "failed" || p.back !== undefined;
      const fixable = p.held === "mistake" && untaken && (!t.open || !p.pane.readOnly);
      if (!button && !fixable) broke.push(`tab ${shown}: the graph is locked with nothing in flight, no button and nothing said`);
      if (t.open && !status.includes(p.held === "mistake" ? WORDS.heldMistake : WORDS.heldFailed)) broke.push(`tab ${shown}: the graph is locked and the pane does not say why: "${status}"`);
    }
    // Locked code: something in flight, or a button.
    if (t.open && p.pane.readOnly && !flying && !p.pane.onRetry) broke.push(`tab ${shown}: the code is read-only with nothing in flight and no button`);
    // What is said is true of this tab.
    if (t.open && older && !(status === WORDS.writing || (p.pane.onRetry && status !== "" && status !== WORDS.writing))) broke.push(`tab ${shown}: code older than its graph, said as "${status}"`);
    if (status === WORDS.writing && !(older && flying)) broke.push(`tab ${shown}: "${status}" with no writing to wait for`);
    if ((status === WORDS.behind || status === WORDS.checking) && !flying) broke.push(`tab ${shown}: "${status}" with nothing in flight`);
    // An empty pane says why, as long as it is empty for that reason: also after another tab.
    if (t.open && t.value === null && t.key === keyOf(h) && !untaken) {
      if (status !== "") emptyWhy[shown] = { key: t.key, why: status };
      else if (emptyWhy[shown]?.key === t.key) broke.push(`tab ${shown}: its pane is empty and no longer says why ("${emptyWhy[shown]!.why}")`);
    }
    // Nothing in flight and nothing locked: the code shown is its graph's.
    if (e.do === "settle" && t.open && !p.locked && !older && t.key !== keyOf(h)) broke.push(`tab ${shown}: settled, and the code is not its graph's`);
  };

  return {
    seen,
    log,
    async play(events: Event[], seed: string, every = false) {
      // Where it ends, everything is answered, on every tab in turn: a tab left locked with
      // nothing asked shows there, whichever tab the sequence ended on.
      const all: Event[] = every ? [...events, ...[0, 1, 2].flatMap((to): Event[] => [{ do: "tab", to }, { do: "settle" }])] : events;
      for (const e of all) {
        await run(e);
        check(e);
        if (seen.broke.length > 0) {
          const short = (x: string | null) => (x === null ? null : `${x.length}:${x.slice(-24)}`);
          const tabs = [1, 2, 3].map((id) => ({ id, value: short(seen.all[id].flow.text.value), synced: short(seen.all[id].flow.text.synced), typed: seen.all[id].flow.text.typed, inStep: seen.all[id].flow.text.key === keyOf(seen.all[id]), lastTyped: short(lastTyped[id]), waits: waits[id] }));
          throw new Error(`seed ${seed}: ${seen.broke[0]}\nafter: ${log.join(" | ")}\nshown: tab ${shown}${viewing ? " (view)" : ""}, locked ${pane().locked}, held ${pane().held}, said "${pane().pane.status}", in flight ${waitingOps().join(",") || "nothing"}\n${JSON.stringify(tabs)}`);
        }
      }
    },
    now,
    pane,
  };
}

// A small generator of its own: the same seed gives the same events.
function rng(seed: number) {
  let a = seed >>> 0;
  return () => {
    a = (a + 0x6d2b79f5) >>> 0;
    let t = a;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}
const TEXTS = ["louder", "loudest", "mistake", "refused", "same", "note"] as const;
/** `close`: the events that bring the tabs close to each other: two texts only, typed in one tab
 *  after another (the same text ends up in several, taken, refused or still worked on), a tab
 *  shown while another's work is in flight, and little else. What holds a tab's work apart from
 *  another's (the tag of the stay it was asked in) is tried by these, not by the wide mix. */
function eventsOf(seed: number, length: number, close = false): Event[] {
  const r = rng(seed);
  const pick = (n: number) => Math.floor(r() * n);
  const out: Event[] = [];
  for (let i = 0; i < length; i++) {
    const x = r();
    if (close) {
      if (x < 0.28) out.push({ do: "type", text: r() < 0.5 ? "mistake" : "louder" });
      else if (x < 0.31) out.push({ do: "format" });
      else if (x < 0.41) out.push({ do: "pause" });
      else if (x < 0.59) out.push({ do: "answer", n: pick(3) });
      else if (x < 0.62) out.push({ do: "fail", n: pick(3) });
      else if (x < 0.66) out.push({ do: "graph", n: pick(GRAPH.length) });
      else if (x < 0.9) out.push({ do: "tab", to: pick(3) });
      else if (x < 0.96) out.push({ do: "gap", to: pick(3), n: pick(3) });
      else if (x < 0.98) out.push({ do: "back" });
      else out.push({ do: "settle" });
      continue;
    }
    if (x < 0.15) out.push({ do: "type", text: TEXTS[pick(TEXTS.length)] });
    else if (x < 0.17) out.push({ do: "format" });
    else if (x < 0.26) out.push({ do: "pause" });
    else if (x < 0.44) out.push({ do: "answer", n: pick(3) });
    else if (x < 0.49) out.push({ do: "fail", n: pick(3) });
    else if (x < 0.61) out.push({ do: "graph", n: pick(GRAPH.length) });
    else if (x < 0.66) out.push({ do: "undo" });
    else if (x < 0.69) out.push({ do: "rename" });
    else if (x < 0.71) out.push({ do: "settings" });
    else if (x < 0.79) out.push({ do: "tab", to: pick(3) });
    else if (x < 0.83) out.push({ do: "gap", to: pick(3), n: pick(3) });
    else if (x < 0.86) out.push({ do: "view" });
    else if (x < 0.89) out.push({ do: "toggle" });
    else if (x < 0.93) out.push({ do: "back" });
    else if (x < 0.97) out.push({ do: "again" });
    else out.push({ do: "settle" });
  }
  return out;
}

const tab = (n: number): Event => ({ do: "tab", to: n - 1 });

// The faults found by reading, each as the events that reach it: every one failed this model on
// the code as it was before its fix (the commit that adds this file says which were run).
describe("the faults found by reading, as events", () => {
  it("another tab's code still worked on, and a tab come to whose code is older than its graph (review of 2026-12-07, 1)", async () => {
    const m = await editor();
    // Tab 2's graph changes and the tab is left before its code is written; tab 1's code is
    // typed and still worked on when tab 2 is shown again.
    await m.play([tab(3), { do: "graph", n: 0 }, tab(1), { do: "type", text: "louder" }, { do: "pause" }, tab(3), { do: "settle" }], "review 5, finding 1");
    expect(m.pane().pane.readOnly).toBe(false);
  });

  it("a graph change whose writing failed, then a key in the code (review of 2026-12-07, 1)", async () => {
    const m = await editor();
    await m.play([{ do: "settle" }, { do: "graph", n: 0 }, { do: "fail", n: 0 }, { do: "fail", n: 0 }, { do: "type", text: "louder" }, { do: "pause" }, { do: "settle" }], "review 3, finding 1");
  });

  it("a failed writing, another tab's writing succeeding, and back: no render takes a key (review of 2026-12-07 on c8e06bd5, 4)", async () => {
    const m = await editor();
    await m.play(
      [{ do: "settle" }, { do: "graph", n: 0 }, { do: "fail", n: 0 }, { do: "fail", n: 0 }, tab(3), { do: "graph", n: 0 }, { do: "settle" }, tab(1), { do: "settle" }],
      "review 4, finding 4",
    );
  });

  it("the same flow in two tabs: one left while its code is written, and come back to", async () => {
    const m = await editor();
    await m.play([{ do: "settle" }, { do: "graph", n: 0 }, tab(3), { do: "settle" }, tab(1), { do: "settle" }], "the two-tab row");
    expect(m.now().flow.text.key).toBe(keyOf(m.now()));
  });

  it("a mistake typed into a pane that never held code: no Back, the code stays editable and says to fix it", async () => {
    const m = await editor();
    await m.play([tab(3), { do: "type", text: "mistake" }, { do: "settle" }], "the row with no Back");
    const p = m.pane();
    expect(p.locked).toBe(true);
    expect(p.held).toBe("mistake");
    expect(p.back).toBeUndefined();
    expect(p.pane.readOnly).toBe(false);
    expect(p.pane.status).toContain(WORDS.heldMistake);
  });
});

// The same for the review after (2026-12-07, on fcaa6cf1).
describe("more faults found by reading, as events", () => {
  it("a graph that can't be made ready to be written (a unit the page does not hold): the code is held with Try again, not emptied", async () => {
    const m = await editor();
    await m.play([{ do: "settle" }, { do: "graph", n: UNPREPARED }, { do: "settle" }], "review 6, finding 1");
    const p = m.pane();
    expect(m.now().flow.text.value).not.toBeNull();
    expect(p.pane.readOnly).toBe(true);
    expect(p.pane.onRetry).toBeDefined();
    // Asked again, it fails the same way and says so again; the change undone, the code is the graph's.
    await m.play([{ do: "again" }, { do: "settle" }], "review 6, finding 1, again");
    expect(m.pane().pane.onRetry).toBeDefined();
    await m.play([{ do: "undo" }, { do: "settle" }], "review 6, finding 1, undone");
    expect(m.pane().pane.readOnly).toBe(false);
  });

  it("the same typed code in two tabs: what one is told of it, or has running for it, is not said in the other's first drawing", async () => {
    const m = await editor();
    // The same mistake typed in a tab of another flow and left there; then in tab 1, where it is
    // refused. Back in the other tab its first drawing says nothing of tab 1's refusal.
    await m.play([tab(2), { do: "type", text: "mistake" }, tab(1), { do: "type", text: "mistake" }, { do: "settle" }, tab(2), { do: "settle" }], "the tab tag, held");
    // And work still running: typed in tab 3, left; typed in tab 1 and waited on; tab 3 shown.
    await m.play([tab(3), { do: "type", text: "louder" }, tab(1), { do: "type", text: "louder" }, { do: "pause" }, tab(3), { do: "settle" }], "the tab tag, running");
  });

  it("the same code in two tabs, and one's answer landing as the other is drawn: nothing of the first is taken into the second", async () => {
    const m = await editor();
    // Tab 3 (the same flow as tab 1) has a node moved, and the code typed; tab 1 the same code,
    // worked on until it is checked.
    await m.play([tab(3), { do: "graph", n: MOVED }, { do: "type", text: "louder" }, tab(1), { do: "type", text: "louder" }, { do: "pause" }], "review 6, finding 2");
    for (let i = 0; i < 6 && !m.pane().checking; i++) await m.play([{ do: "answer", n: 0 }], "review 6, finding 2");
    expect(m.pane().checking).toBe(true);
    const moved = m.seen.all[3].nodes[0];
    await m.play([{ do: "gap", to: 2, n: 0, op: "check" }, { do: "settle" }], "review 6, finding 2");
    // Taken there from its own graph: the node moved is where it was moved to.
    const after = m.seen.all[3].nodes.find((n) => n.id === moved.id)!;
    expect(m.seen.all[3].flow.text.synced).toBe(LOUDER);
    expect(after.position).toEqual(moved.position);
  });

  it("a flow named while its typed code is checked (a first save): the work ends and is asked again, nothing is left waiting", async () => {
    // The typed code's steps are had and laid over what the graph stood for, and that reading is
    // still in flight when the name changes (the name is part of what a code stands for): the
    // reading is let go, neither of its answers comes, and the work ends there and is asked
    // again. The sequences are the shortest that left the graph locked with nothing in flight
    // when that ending is taken out (found by trying every sequence of up to five answers and
    // namings, 2026-12-07).
    const a = (n: number): Event => ({ do: "answer", n });
    const rn: Event = { do: "rename" };
    for (const mid of [[a(0), rn, a(0), rn], [rn, a(0), a(0), rn], [a(1), rn, a(1), rn], [rn, a(1), a(1), rn]]) {
      const m = await editor();
      await m.play([{ do: "settle" }, { do: "type", text: "louder" }, { do: "pause" }, ...mid, { do: "settle" }], "review 6, finding 3", true);
      act(() => root?.unmount());
      root = null;
    }
  });

  // OWED (found 2026-12-07 while writing the row above; not fixed in that order): a flow named
  // three times while its typed code is worked on, and the pane says "Updating the code…" while
  // no writing of this tab's graph under its name is in flight. Fails with and without the
  // writing shared per state (bac48ccd). It passes while the fault shows as this very message;
  // once fixed, nothing is thrown and it fails: then it becomes a row that expects no fault.
  it("OWED: a flow named three times while its typed code is worked on: the pane says it updates the code only while it does", async () => {
    const a = (n: number): Event => ({ do: "answer", n });
    const rn: Event = { do: "rename" };
    const m = await editor();
    await expect(m.play([{ do: "settle" }, { do: "type", text: "louder" }, { do: "pause" }, rn, a(0), rn, a(0), rn, { do: "settle" }], "owed, three namings", true)).rejects.toThrow(`seed owed, three namings: tab 1: "${WORDS.writing}" with no writing to wait for`);
  });

  it("a pane emptied because its graph can't be written as code still says why after another tab", async () => {
    const m = await editor();
    await m.play([{ do: "settle" }, { do: "graph", n: 2 }, { do: "settle" }], "review 6, finding 4");
    const why = m.pane().pane.status;
    expect(m.now().flow.text.value).toBeNull();
    expect(why).not.toBe("");
    await m.play([tab(2), { do: "settle" }, tab(1), { do: "settle" }], "review 6, finding 4");
    expect(m.pane().pane.status).toBe(why);
  });
});

describe("any sequence of events on three tabs keeps the three promises", () => {
  const only = process.env.HOLON_MODEL_SEED;
  const seeds = only ? [Number(only)] : Array.from({ length: 40 }, (_, i) => 20261208 + i * 7919);
  for (const seed of seeds) {
    it(`seed ${seed}`, async () => {
      // Every other seed, the third tab holds the very same code as the first from the start.
      const m = await editor(seed % 2 === 0);
      await m.play(eventsOf(seed, 45), String(seed), true);
    });
  }
  // The tabs brought close to each other (see `eventsOf`), the third always with the first's code.
  for (const seed of only ? [] : Array.from({ length: 20 }, (_, i) => 20261209 + i * 104729)) {
    it(`tabs close to each other, seed ${seed}`, async () => {
      const m = await editor(false);
      await m.play(eventsOf(seed, 45, true), `close ${seed}`, true);
    });
  }
});
