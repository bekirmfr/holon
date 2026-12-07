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
// The oracle reads only what each tab holds (its flow.text, its graph) and what waits in the fake
// worker, never the hook's own flags: a rule copied from the code passes with the code's fault
// (the review of 2026-12-08: the watcher that used `locked` to decide what "older" meant).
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

type Sent = { id: number; ask: WorkerAsk };
class FakeWorker {
  static all: FakeWorker[] = [];
  onmessage: ((e: { data: WorkerSaid }) => void) | null = null;
  onerror: ((e: unknown) => void) | null = null;
  waiting: Sent[] = [];
  ended = false;
  constructor() {
    FakeWorker.all.push(this);
  }
  postMessage(m: Sent) {
    this.waiting.push(m);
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
      return ev.print_holon(ask.name ?? undefined, JSON.parse(ask.doc), ask.names, ask.bindings ?? undefined);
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
/** The n-th worker with something waiting answers it, or fails on it. */
async function meet(n: number, fail: boolean) {
  await act(async () => {
    await tick();
    const ws = live();
    if (ws.length > 0) {
      const w = ws[n % ws.length];
      const m = w.waiting.shift()!;
      if (fail) w.onmessage?.({ data: { id: m.id, ok: false, error: "unreachable", ms: 1, fatal: true } });
      else {
        try {
          w.onmessage?.({ data: { id: m.id, ok: true, value: answerOf(m.ask), ms: 1, build: "one" } });
        } catch (e) {
          w.onmessage?.({ data: { id: m.id, ok: false, error: e instanceof Error ? e.message : String(e), ms: 1, build: "one" } });
        }
      }
    }
    await tick();
  });
}

const HELLO = samples().find((s) => s.name === "hello-api")!;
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
type Seen = { pane: Pane | null; all: Record<number, Held>; change: ((u: (h: Held) => Held) => void) | null; broke: string[] };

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
    const older = olderOf(all[tabId], viewing);
    if (older && !pane.pane.readOnly) seen.broke.push(`tab ${tabId}: code older than its graph was editable in a render`);
    for (const [id, h] of Object.entries(all)) if (h.flow.text.value === KEYED) seen.broke.push(`tab ${id}: a key typed into code older than its graph was taken`);
    useLayoutEffect(() => {
      if (older) pane.pane.onEdit(KEYED, false);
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
];

type Event =
  | { do: "type"; text: "louder" | "loudest" | "mistake" | "refused" | "same" | "note" }
  | { do: "pause" }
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

/** The editor on three tabs (the same sample opened three times; the third with an empty pane, as
 *  of a graph that can't be written as code), and the model beside it. */
async function editor() {
  const ev = new Evaluator();
  const tabOf = (empty: boolean): Held => {
    const t = tabFromDocument(HELLO.name, buildSample(HELLO, ev), false, ev);
    const text: TextState = empty ? { open: true, value: null, key: syncKeyOf(t.nodes, t.edges, t.meta.settings, t.meta.name), synced: null, typed: false } : { ...t.meta.text, open: true };
    return { flow: { ...t.meta, text }, nodes: t.nodes, edges: t.edges };
  };
  const first: Record<number, Held> = { 1: tabOf(false), 2: tabOf(false), 3: tabOf(true) };
  FakeWorker.all = [];
  vi.resetModules();
  vi.stubGlobal("Worker", FakeWorker);
  (await import("../wasm/holon_wasm.js")).initSync({ module: WASM });
  const { useTextPane } = await import("./useTextPane");
  const compiler = await import("./compiler");
  expect(compiler.BACKGROUND).toBe(true);
  const Probe = probeOf(useTextPane);
  const seen: Seen = { pane: null, all: first, change: null, broke: [] };
  root = createRoot(document.createElement("div"));
  let shown = 1;
  let viewing = false;
  const show = () => act(() => root!.render(<Probe first={first} ev={ev} seen={seen} tabId={shown} viewing={viewing} />));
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
      const older = olderOf(now(), viewing);
      act(() => p.pane.onEdit(text, false));
      // Promise 1, by the key itself.
      if (older) {
        if (now().flow.text.value !== t.value) seen.broke.push(`tab ${shown}: code older than its graph took what was typed`);
        return;
      }
      lastTyped[shown] = text;
      waits[shown] = true;
      pausing = true;
    } else if (e.do === "pause") {
      await act(async () => {
        await tick(340);
      });
      pausing = false;
    } else if (e.do === "answer") await meet(e.n, false);
    else if (e.do === "fail") await meet(e.n, true);
    else if (e.do === "graph" || e.do === "undo") {
      // The page's own guard (lockedGraph.ts's whenFree): a locked graph takes no change, and the
      // refusal is said. In view nothing is edited.
      if (viewing || p.locked) return;
      const h = now();
      const to = e.do === "graph" ? GRAPH[e.n % GRAPH.length](h) : undo[shown].pop();
      if (!to || (to.nodes === h.nodes && to.edges === h.edges)) return;
      if (e.do === "graph") undo[shown].push({ nodes: h.nodes, edges: h.edges });
      act(() => seen.change!((x) => ({ ...x, nodes: to.nodes, edges: to.edges })));
      graphs[shown] = { nodes: to.nodes, edges: to.edges };
    } else if (e.do === "tab") {
      // The tab shown already, shown again: nothing happens.
      if (shown === 1 + (e.to % 3) && !viewing) return;
      shown = 1 + (e.to % 3);
      viewing = false;
      pausing = false;
      show();
    } else if (e.do === "view") {
      viewing = !viewing;
      pausing = false;
      show();
    } else if (e.do === "toggle") act(() => p.toggle());
    else if (e.do === "back") {
      const back = p.pane.onBack ?? p.back;
      if (!back) return;
      act(() => back());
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
    }
    if (viewing) return;
    // Promise 2: the tab shown.
    const p = pane();
    const h = now();
    const t = h.flow.text;
    const flying = pausing || waitingOps().length > 0;
    const untaken = notTaken(t);
    const older = olderOf(h, viewing);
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
    // Nothing in flight and nothing locked: the code shown is its graph's.
    if (e.do === "settle" && t.open && !p.locked && !older && t.key !== keyOf(h)) broke.push(`tab ${shown}: settled, and the code is not its graph's`);
  };

  return {
    seen,
    log,
    async play(events: Event[], seed: string) {
      for (const e of events) {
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
function eventsOf(seed: number, length: number): Event[] {
  const r = rng(seed);
  const pick = (n: number) => Math.floor(r() * n);
  const out: Event[] = [];
  for (let i = 0; i < length; i++) {
    const x = r();
    if (x < 0.16) out.push({ do: "type", text: TEXTS[pick(TEXTS.length)] });
    else if (x < 0.26) out.push({ do: "pause" });
    else if (x < 0.46) out.push({ do: "answer", n: pick(3) });
    else if (x < 0.52) out.push({ do: "fail", n: pick(3) });
    else if (x < 0.66) out.push({ do: "graph", n: pick(GRAPH.length) });
    else if (x < 0.71) out.push({ do: "undo" });
    else if (x < 0.83) out.push({ do: "tab", to: pick(3) });
    else if (x < 0.86) out.push({ do: "view" });
    else if (x < 0.89) out.push({ do: "toggle" });
    else if (x < 0.93) out.push({ do: "back" });
    else if (x < 0.97) out.push({ do: "again" });
    else out.push({ do: "settle" });
  }
  // Where it ends, everything is answered: a tab left locked with nothing asked shows here.
  out.push({ do: "settle" });
  return out;
}

const tab = (n: number): Event => ({ do: "tab", to: n - 1 });

// The faults found by reading, each as the events that reach it: every one failed this model on
// the code as it was before its fix (the commit that adds this file says which were run).
describe("the faults found by reading, as events", () => {
  it("another tab's code still worked on, and a tab come to whose code is older than its graph (review of 2026-12-08, 1)", async () => {
    const m = await editor();
    // Tab 2's graph changes and the tab is left before its code is written; tab 1's code is
    // typed and still worked on when tab 2 is shown again.
    await m.play([tab(2), { do: "graph", n: 0 }, tab(1), { do: "type", text: "louder" }, { do: "pause" }, tab(2), { do: "settle" }], "review 5, finding 1");
    expect(m.pane().pane.readOnly).toBe(false);
  });

  it("a graph change whose writing failed, then a key in the code (review of 2026-12-07, 1)", async () => {
    const m = await editor();
    await m.play([{ do: "settle" }, { do: "graph", n: 0 }, { do: "fail", n: 0 }, { do: "fail", n: 0 }, { do: "type", text: "louder" }, { do: "pause" }, { do: "settle" }], "review 3, finding 1");
  });

  it("a failed writing, another tab's writing succeeding, and back: no render takes a key (review of 2026-12-08 on c8e06bd5, 4)", async () => {
    const m = await editor();
    await m.play(
      [{ do: "settle" }, { do: "graph", n: 0 }, { do: "fail", n: 0 }, { do: "fail", n: 0 }, tab(2), { do: "graph", n: 0 }, { do: "settle" }, tab(1), { do: "settle" }],
      "review 4, finding 4",
    );
  });

  it("the same flow in two tabs: one left while its code is written, and come back to", async () => {
    const m = await editor();
    await m.play([{ do: "settle" }, { do: "graph", n: 0 }, tab(2), { do: "settle" }, tab(1), { do: "settle" }], "the two-tab row");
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

describe("any sequence of events on three tabs keeps the three promises", () => {
  const only = process.env.HOLON_MODEL_SEED;
  const seeds = only ? [Number(only)] : Array.from({ length: 40 }, (_, i) => 20261208 + i * 7919);
  for (const seed of seeds) {
    it(`seed ${seed}`, async () => {
      const m = await editor();
      await m.play(eventsOf(seed, 45), String(seed));
    });
  }
});
