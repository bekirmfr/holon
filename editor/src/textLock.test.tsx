// What is typed in the text, until it is taken or refused: the canvas is locked, the text's steps
// are drawn on it but are not the flow's, and the text typed is never written over.
//
// Guards:
// - from a key typed until its text is taken or refused the pane says the canvas is locked;
// - a text's steps are handed over to be drawn as soon as they are lowered, and the flow's own
//   nodes, its text of record and its settings stay as they were until the check has passed;
// - a text the check refuses leaves the flow exactly as it was, says what the check says, and
//   unlocks;
// - a canvas change that gets through while the text is ahead, whatever it is (a node or a wire
//   deleted, a wire drawn, a node added, a value changed, a move, an earlier canvas put back),
//   before the text's steps are drawn or while it is checked, does not write the text again from
//   the canvas: what was typed stays, and is what the flow becomes when it is taken;
// - what is typed in one tab, and not yet taken, is not carried to another.
//
// Why: the check runs off the page (compiler.ts) for seconds on a large flow. With the canvas
// editable meanwhile, a wire deleted during the check wrote the text again from the canvas and the
// line just typed was gone, undo or not (seen live on the workroom copy, 2026-12-04). And steps of
// a text not yet checked, put among the flow's nodes, could be edited, saved or carried to another
// tab before the compiler stood behind them.
//
// If it fails: typing is lost to a canvas edit made during the check, or a person edits or keeps
// the steps of a text the compiler then refuses.

import { readFileSync } from "node:fs";
import { isVerdict, printed } from "./printed";
import { join } from "node:path";
import { act, useCallback, useLayoutEffect, useRef, useState } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import type { Edge } from "@xyflow/react";
import { Evaluator, check_text, compile_checked, compile_steps, compiler_version, initSync } from "../wasm/holon_wasm.js";
import type { WorkerAsk, WorkerSaid } from "./compileWorker";
import type { PrimitiveNodeType } from "./PrimitiveNode";
import { structuralKey } from "./flowDoc";
import { WORDS } from "./compilingWords";
import { buildSample, samples } from "./samples";
import { sourceToSave, syncKeyOf, tabFromDocument, type FlowMeta, type TabState } from "./tabs";
import type { useTextPane as UseTextPane } from "./useTextPane";
import { DROPPED_KEPT_MS } from "./useTextPane";
import type { useBottomPane as UseBottomPane } from "./useBottomPane";

// Compiled once: each test's editor is of modules of its own (`opened`), all on this one module.
const WASM = new WebAssembly.Module(readFileSync(join(process.cwd(), "wasm", "holon_wasm_bg.wasm")));
initSync({ module: WASM });

// A slow start (a loaded machine: the first import of the editor's modules took over the usual
// 5 s once, and the 41 tests after it fell with it, 2026-12-05) is not a failure of what is
// tested: the modules are read once before any test, and a test is given long.
vi.setConfig({ testTimeout: 30_000 });
beforeAll(async () => {
  (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
  await import("./useTextPane");
  await import("./useBottomPane");
}, 120_000);

// The worker answers when the test says, with the bridge's own answers (as compiler.test.ts).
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
      return ask.lines ? printed(ev, ask.name, JSON.parse(ask.doc), ask.names, ask.bindings, true) : printed(ev, ask.name, JSON.parse(ask.doc), ask.names, ask.bindings, false);
    } finally {
      ev.free();
    }
  }
  throw new Error(`not answered here: ${ask.op}`);
}
const tick = (ms = 5) => new Promise((r) => setTimeout(r, ms));
/** The worker answers the next thing waiting of `op`; false when nothing of it waits. */
async function answer(op: WorkerAsk["op"]): Promise<boolean> {
  let done = false;
  await act(async () => {
    await tick();
    const w = FakeWorker.all.find((x) => !x.ended && x.waiting[0]?.ask.op === op);
    if (w) {
      const m = w.waiting.shift()!;
      try {
        w.onmessage?.({ data: { id: m.id, ok: true, value: answerOf(m.ask), ms: 1, build: "one" } });
      } catch (e) {
        w.onmessage?.({ data: { id: m.id, ok: false, error: e instanceof Error ? e.message : String(e), ms: 1, build: "one", verdict: isVerdict(e) } });
      }
      done = true;
    }
    await tick();
  });
  return done;
}
const waitingOps = () => FakeWorker.all.filter((w) => !w.ended).flatMap((w) => w.waiting.map((m) => m.ask.op));

type Pane = ReturnType<typeof UseTextPane>;
type Seen = { pane: Pane | null; flow: FlowMeta | null; nodes: PrimitiveNodeType[]; edges: Edge[]; drawn: ({ nodes: PrimitiveNodeType[]; edges: Edge[] } | null)[]; setNodes: ((ns: PrimitiveNodeType[]) => void) | null; setEdges: ((es: Edge[]) => void) | null; setFlow: ((u: (m: FlowMeta) => FlowMeta) => void) | null; unguarded: string[]; typeInWindow: boolean };

function probeOf(useTextPane: typeof UseTextPane) {
  // One hook for every tab, as in the editor: each tab has its own flow, nodes and wires, and
  // the tab shown picks which the hook is given.
  type Held = { flow: FlowMeta; nodes: PrimitiveNodeType[]; edges: Edge[] };
  return function Probe({ tab, other, ev, seen, tabId, viewing }: { tab: TabState; other: TabState; ev: Evaluator; seen: Seen; tabId: number; viewing: boolean }) {
    const [held, setHeld] = useState<Record<number, Held>>({ 1: { flow: tab.meta, nodes: tab.nodes, edges: tab.edges }, 2: { flow: other.meta, nodes: other.nodes, edges: other.edges } });
    const shown = useRef(tabId);
    shown.current = tabId;
    const { flow, nodes, edges } = held[tabId];
    const change = useCallback((u: (h: Held) => Held) => setHeld((all) => ({ ...all, [shown.current]: u(all[shown.current]) })), []);
    const setFlow = useCallback((u: (m: FlowMeta) => FlowMeta) => change((h) => ({ ...h, flow: u(h.flow) })), [change]);
    const setEdges = useCallback((es: Edge[]) => change((h) => ({ ...h, edges: es })), [change]);
    const live = useRef<{ nodes: PrimitiveNodeType[]; edges: Edge[] }>({ nodes, edges });
    live.current = { nodes, edges };
    const setNodes = useCallback((u: PrimitiveNodeType[] | ((ns: PrimitiveNodeType[]) => PrimitiveNodeType[])) => change((h) => ({ ...h, nodes: typeof u === "function" ? u(h.nodes) : u })), [change]);
    const idRef = useRef(tab.idCounter);
    const onCandidate = useCallback((d: { nodes: PrimitiveNodeType[]; edges: Edge[] } | null) => void seen.drawn.push(d), [seen]);
    seen.pane = useTextPane({ flow, setFlow, nodes, edges, canvasKey: structuralKey(nodes, edges), live, setNodes, setEdges, ev, idRef, viewing, run: null, onPick: () => undefined, tabId, onCandidate });
    seen.flow = flow;
    seen.nodes = nodes;
    seen.edges = edges;
    seen.setNodes = setNodes;
    seen.setEdges = setEdges;
    seen.setFlow = setFlow;
    // Every render of every row: a text that is another canvas's than the one drawn, with
    // nothing typed waiting, is read only in that very render. And where a row asks for it
    // (`typeInWindow`), a key is typed right then, before any effect of the pane has run: the
    // window a flag set by an effect left open (review of 2026-12-07). Told from what the tab
    // holds alone, not from the pane's own `locked`: with the code's own rule copied here, a
    // render the code got wrong was a render this skipped (the review after it; the class is held
    // over any sequence of events by textModel.test.tsx).
    const t = flow.text;
    const older = !viewing && t.open && t.key !== syncKeyOf(nodes, edges, flow.settings, flow.name) && !(t.typed && t.value !== null && t.value !== (t.synced ?? ""));
    if (older && !seen.pane.pane.readOnly) seen.unguarded.push(`tab ${tabId}: an older text was editable`);
    useLayoutEffect(() => {
      if (older && seen.typeInWindow) seen.pane!.pane.onEdit(LOUDER, false);
    });
    return null;
  };
}

const HELLO = samples().find((s) => s.name === "hello-api")!;
/** The sample with one call more: a canvas with one node more. */
const LOUDER = 'import { flow, route, uppercase } from "holon"\n\nflow("hello-api", { deployment: { port: 8101 } })\n\nroute.get("/hello/:name", (req) => {\n  return uppercase(`Hello, ${req.params.name}`)\n})\n';
/** A text that lowers and that the write-back check refuses (holon-author's on_par.rs, OWED). */
const REFUSED = 'import { action, flow } from "holon"\nimport { go } from "flow:me"\n\nflow("me")\n\nexport const go = action(async (input) => {\n  const r = await go(input)\n  return r\n})\n';
const MISTAKE = 'import { flow, route } from "holon"\n\nflow("hello-api", { deployment: { port: 8101 } })\n\nroute.get("/hello/:name", (req) => nope)\n';

let root: Root | null = null;
let below: Root | null = null;
/** The compiler and the bottom pane's hook of the editor `opened` made (its modules are its own). */
let compiler: typeof import("./compiler");
let useBottomPane: typeof UseBottomPane;
/** The row's own view of its pane: looked at after every row for a render that broke the rule. */
let watched: Seen | null = null;
afterEach(() => {
  act(() => root?.unmount());
  act(() => below?.unmount());
  const unguarded = watched?.unguarded ?? [];
  watched = null;
  // In no render of the row was a text older than its canvas open to edits.
  expect(unguarded).toEqual([]);
  root = null;
  below = null;
  vi.unstubAllGlobals();
});

/** The sample's draft with its text open, in an editor whose compiles go to a worker. */
type Show = (tabId: number, viewing?: boolean) => void;
async function opened({ empty = false } = {}) {
  // The draft is built before there are workers: at once, on this thread.
  const ev = new Evaluator();
  const tab = tabFromDocument(HELLO.name, buildSample(HELLO, ev), false, ev);
  tab.meta.text = { ...tab.meta.text, open: true };
  // A pane with no text, as of a canvas that can't be written as text: none is asked for it.
  if (empty) tab.meta.text = { open: true, value: null, key: syncKeyOf(tab.nodes, tab.edges, tab.meta.settings, tab.meta.name), synced: null, typed: false };
  // Another tab: the same sample, opened apart.
  const other = tabFromDocument(HELLO.name, buildSample(HELLO, ev), false, ev);
  other.meta.text = { ...other.meta.text, open: true };
  if (!empty) expect(tab.meta.text.synced).toBe(tab.meta.text.value);
  FakeWorker.all = [];
  vi.resetModules();
  vi.stubGlobal("Worker", FakeWorker);
  (await import("../wasm/holon_wasm.js")).initSync({ module: WASM });
  const { useTextPane } = await import("./useTextPane");
  compiler = await import("./compiler");
  useBottomPane = (await import("./useBottomPane")).useBottomPane;
  expect(compiler.BACKGROUND).toBe(true);
  const Probe = probeOf(useTextPane);
  const seen: Seen = { pane: null, flow: null, nodes: [], edges: [], drawn: [], setNodes: null, setEdges: null, setFlow: null, unguarded: [], typeInWindow: false };
  watched = seen;
  root = createRoot(document.createElement("div"));
  const show: Show = (tabId, viewing = false) => act(() => root!.render(<Probe tab={tab} other={other} ev={ev} seen={seen} tabId={tabId} viewing={viewing} />));
  show(1);
  // What the canvas stands for is asked once, to link the text to it.
  while (await answer("whole")) {
    // each answered
  }
  expect(seen.pane!.locked).toBe(false);
  return { seen, tab, show };
}
/** `text` typed, and the pause after typing over. */
async function typed(seen: Seen, text: string) {
  act(() => seen.pane!.pane.onEdit(text, false));
  expect(seen.pane!.locked).toBe(true);
  await act(async () => {
    await tick(350);
  });
}
const names = (ns: PrimitiveNodeType[]) => ns.map((n) => n.data.name).sort();

// Every way the canvas changes, as the change it makes to the flow's nodes and wires: whatever
// made it (a key, a drag, the palette, a paste, undo, a panel), this is what the text pane sees.
const CHANGES: [string, (ns: PrimitiveNodeType[], es: Edge[]) => { nodes: PrimitiveNodeType[]; edges: Edge[] }][] = [
  ["a node deleted (the Delete key, a cut)", (ns, es) => ({ nodes: ns.slice(1), edges: es.filter((e) => e.source !== ns[0].id && e.target !== ns[0].id) })],
  ["a wire deleted", (ns, es) => ({ nodes: ns, edges: es.slice(1) })],
  ["a wire drawn", (ns, es) => ({ nodes: ns, edges: [...es, { ...es[0], id: "drawn", source: es[es.length - 1].source, sourceHandle: es[es.length - 1].sourceHandle }] })],
  ["a node added (dragged from the palette, pasted)", (ns, es) => ({ nodes: [...ns, { ...ns[0], id: "added-99" }], edges: es })],
  ["a node's own value changed (in the node, in the Inspector)", (ns, es) => ({ nodes: ns.map((n, i) => (i === 0 ? { ...n, data: { ...n.data, params: [...n.data.params, { kind: "Frozen" as const, name: "changed", value: '"by hand"' }] } } : n)), edges: es })],
  ["a node moved", (ns, es) => ({ nodes: ns.map((n, i) => (i === 0 ? { ...n, position: { x: n.position.x + 40, y: n.position.y + 40 } } : n)), edges: es })],
  ["an earlier canvas put back (undo, redo)", (ns, es) => ({ nodes: ns.slice(0, 2), edges: es.filter((e) => ns.slice(0, 2).some((n) => n.id === e.source) && ns.slice(0, 2).some((n) => n.id === e.target)) })],
];

describe("what is typed, until it is taken or refused", () => {
  it("its steps are drawn at once and are not the flow's; the canvas is locked until the check has passed, then takes them", async () => {
    const { seen, tab } = await opened();
    const before = { nodes: seen.nodes, synced: seen.flow!.text.synced, key: seen.flow!.text.key };
    await typed(seen, LOUDER);
    expect(seen.pane!.locked).toBe(true);
    expect(seen.pane!.checking).toBe(false);
    expect(seen.drawn.filter(Boolean)).toHaveLength(0);

    // Its steps are lowered: drawn, and the check is asked.
    expect(await answer("compile")).toBe(true);
    const drawn = seen.drawn[seen.drawn.length - 1]!;
    expect(names(drawn.nodes)).toContain("uppercase");
    expect(seen.pane!.locked).toBe(true);
    expect(seen.pane!.checking).toBe(true);
    expect(seen.pane!.pane.status).toBe(WORDS.checking);
    // The flow is as it was: its nodes, the text it stands for.
    expect(seen.nodes).toBe(before.nodes);
    expect(names(seen.nodes)).not.toContain("uppercase");
    expect(seen.flow!.text.synced).toBe(before.synced);
    expect(seen.flow!.text.key).toBe(before.key);
    expect(seen.flow!.text.value).toBe(LOUDER);
    expect(waitingOps()).toContain("check");

    // The check passes: the steps drawn are the flow's, and the canvas is its own again.
    expect(await answer("check")).toBe(true);
    expect(seen.pane!.locked).toBe(false);
    expect(seen.drawn[seen.drawn.length - 1]).toBeNull();
    expect(seen.nodes.map((n) => n.id)).toEqual(drawn.nodes.map((n) => n.id));
    expect(seen.flow!.text.synced).toBe(LOUDER);
    expect(seen.pane!.pane.status).toBe("");
    // A node the text did not touch is the one that was there.
    const request = tab.nodes.find((n) => n.data.name === "request")!;
    expect(seen.nodes.find((n) => n.data.name === "request")!.id).toBe(request.id);
  });

  it("a text the check refuses: drawn while it is checked, then nothing of it is left and the check's words are said", async () => {
    const { seen } = await opened();
    const before = { nodes: seen.nodes, edges: seen.edges, flow: seen.flow! };
    await typed(seen, REFUSED);
    expect(await answer("compile")).toBe(true);
    expect(seen.drawn[seen.drawn.length - 1]).not.toBeNull();
    expect(seen.pane!.locked).toBe(true);
    expect(seen.nodes).toBe(before.nodes);

    expect(await answer("check")).toBe(true);
    // Not taken: the canvas shows the flow's own steps again, and stays locked.
    expect(seen.pane!.locked).toBe(true);
    expect(seen.pane!.held).toBe("mistake");
    expect(seen.drawn[seen.drawn.length - 1]).toBeNull();
    expect(seen.nodes).toBe(before.nodes);
    expect(seen.edges).toBe(before.edges);
    expect(seen.flow!.settings).toBe(before.flow.settings);
    expect(seen.flow!.text.synced).toBe(before.flow.text.synced);
    expect(seen.flow!.text.key).toBe(before.flow.text.key);
    // What was typed is still in the pane, with what the check says of it.
    expect(seen.flow!.text.value).toBe(REFUSED);
    const said = check_text({ text: REFUSED, version: compiler_version() }) as { ok: boolean; error: string };
    expect(said.ok).toBe(false);
    expect(seen.pane!.pane.status).toContain(said.error.replace(/^\d+:\d+: /, ""));
    expect(seen.pane!.pane.status).toContain(WORDS.refused);
  });

  it("a text with a mistake: nothing drawn, the mistake said, the canvas the flow's own and locked", async () => {
    const { seen } = await opened();
    const before = seen.nodes;
    await typed(seen, MISTAKE);
    expect(await answer("compile")).toBe(true);
    expect(seen.pane!.locked).toBe(true);
    expect(seen.pane!.held).toBe("mistake");
    expect(seen.drawn.filter(Boolean)).toHaveLength(0);
    expect(seen.nodes).toBe(before);
    expect(seen.pane!.pane.status).toContain('unknown name "nope"');
  });

  describe("a canvas change that gets through while the text is ahead never writes over what was typed", () => {
    for (const [what, change] of CHANGES) {
      for (const when of ["before its steps are drawn", "while it is checked"] as const) {
        it(`${what}, ${when}`, async () => {
          const { seen } = await opened();
          await typed(seen, LOUDER);
          if (when === "while it is checked") expect(await answer("compile")).toBe(true);
          const to = change(seen.nodes, seen.edges);
          act(() => {
            seen.setNodes!(to.nodes);
            seen.setEdges!(to.edges);
          });
          await act(async () => {
            await tick(20);
          });
          // The text is as typed, and nothing was asked to write it again from the canvas.
          expect(seen.flow!.text.value).toBe(LOUDER);
          expect(waitingOps()).not.toContain("print");
          expect(seen.pane!.locked).toBe(true);
          // Taken: the flow is what was typed.
          while ((await answer("compile")) || (await answer("check")) || (await answer("print")) || (await answer("whole"))) {
            // each answered
          }
          expect(seen.pane!.locked).toBe(false);
          expect(seen.flow!.text.value).toBe(LOUDER);
          expect(seen.flow!.text.synced).toBe(LOUDER);
          expect(names(seen.nodes)).toContain("uppercase");
        });
      }
    }
  });

  it("another tab shown while it is checked: nothing of it is drawn or taken there", async () => {
    const { seen, show } = await opened();
    await typed(seen, LOUDER);
    expect(await answer("compile")).toBe(true);
    expect(seen.drawn[seen.drawn.length - 1]).not.toBeNull();
    show(2);
    const there = seen.nodes;
    expect(seen.pane!.locked).toBe(false);
    expect(seen.drawn[seen.drawn.length - 1]).toBeNull();
    await drain();
    expect(seen.nodes).toBe(there);
    expect(names(seen.nodes)).not.toContain("uppercase");
    expect(seen.pane!.locked).toBe(false);
  });
});

/** Every answer waited for is given, until nothing waits. */
async function drain() {
  while ((await answer("compile")) || (await answer("check")) || (await answer("print")) || (await answer("whole"))) {
    // each answered
  }
}
/** The sample's canvas with one value changed by hand: a canvas whose text is written again. */
const greetingChanged = (ns: PrimitiveNodeType[]) =>
  ns.map((n) => (n.data.name === "const" ? { ...n, data: { ...n.data, params: n.data.params.map((p) => (p.kind === "Frozen" && p.name === "value" ? { ...p, value: "Hi, " } : p)) } } : n));
const greeting: (typeof CHANGES)[number][1] = (ns, es) => ({ nodes: greetingChanged(ns), edges: es });
/** The louder text, typed on. */
const LOUDEST = LOUDER.replace("Hello,", "HELLO,");

// What is typed is the newest truth: an answer that comes late, for a text or a canvas that is no
// longer the one shown, changes nothing, whatever it answers. Each row: what the person does
// while something is worked out, and the answer that then arrives.
//
// Why: a review of this change (2026-12-05) found three ways typed code was lost to a late
// answer: the canvas written as text over what was typed meanwhile; an earlier text's verdict
// lifting the lock with a newer one waiting; a tab left and come back to with its typed text
// never asked again. If it fails: what a person typed is replaced or dropped without a word.
describe("an answer that arrives late never replaces or unlocks what was typed since", () => {
  for (const late of ["its steps", "its verdict"] as const) {
    it(`an earlier text's ${late.slice(4)}, after the text was typed on (before the pause is over)`, async () => {
      const { seen } = await opened();
      const before = seen.nodes;
      await typed(seen, LOUDER);
      if (late === "its verdict") expect(await answer("compile")).toBe(true);
      // Typed on; the earlier text's answer comes inside the pause.
      act(() => seen.pane!.pane.onEdit(LOUDEST, false));
      expect(await answer(late === "its verdict" ? "check" : "compile")).toBe(true);
      expect(seen.pane!.locked).toBe(true);
      expect(seen.flow!.text.value).toBe(LOUDEST);
      expect(seen.nodes).toBe(before);
      // A canvas change that gets through then writes nothing over it.
      expect(waitingOps()).not.toContain("print");
      await act(async () => {
        await tick(350);
      });
      await drain();
      expect(seen.pane!.locked).toBe(false);
      expect(seen.flow!.text.value).toBe(LOUDEST);
      expect(seen.flow!.text.synced).toBe(LOUDEST);
    });
  }

  for (const when of ["before its steps are drawn", "while it is checked"] as const) {
    it(`a tab left ${when} and come back to: its text is asked again, and taken`, async () => {
      const { seen, show } = await opened();
      await typed(seen, LOUDER);
      if (when === "while it is checked") expect(await answer("compile")).toBe(true);
      show(2);
      await drain();
      show(1);
      // Back: what was typed is asked again (answered at once where its answers were kept: a
      // compile about to end is left to end, compiler.ts), and the canvas takes it.
      expect(seen.flow!.text.value).toBe(LOUDER);
      await drain();
      expect(seen.pane!.locked).toBe(false);
      expect(seen.flow!.text.synced).toBe(LOUDER);
      expect(names(seen.nodes)).toContain("uppercase");
    });
  }

  it("a tab left with a text that is refused, and come back to: it is said again", async () => {
    const { seen, show } = await opened();
    await typed(seen, MISTAKE);
    show(2);
    await drain();
    show(1);
    await drain();
    expect(seen.pane!.locked).toBe(true);
    expect(seen.flow!.text.value).toBe(MISTAKE);
    expect(seen.pane!.pane.status).toContain('unknown name "nope"');
    expect(seen.pane!.pane.status).toContain(WORDS.refused);
  });
});

// The bottom pane's Problems and Check, for a text given by the test.
type Bottom = ReturnType<typeof UseBottomPane>;
function showBelow(seen: { bottom: Bottom | null }) {
  const hook = useBottomPane;
  function Probe({ text }: { text: string }) {
    seen.bottom = hook({ text, shown: true, onShown: () => undefined });
    return null;
  }
  below = createRoot(document.createElement("div"));
  return (text: string) => act(() => below!.render(<Probe text={text} />));
}

describe("an answer that arrives late says nothing of a text typed since: Problems and Check", () => {
  it("Check pressed, then the text typed on: the earlier text's count is not said of the new one", async () => {
    await opened();
    const seen: { bottom: Bottom | null } = { bottom: null };
    const show = showBelow(seen);
    show(LOUDER);
    act(() => void seen.bottom!.check());
    expect(seen.bottom!.checked).toBe("Checking…");
    show(MISTAKE);
    expect(seen.bottom!.checked).toBe("");
    // Whatever was asked for the earlier text answers now, if it still waits.
    await drain();
    expect(seen.bottom!.checked).toBe("");
    await act(async () => {
      await tick(300);
    });
    await drain();
    expect(seen.bottom!.checked).toBe("");
    expect(seen.bottom!.problems.map((p) => p.message).join(" ")).toContain('unknown name "nope"');
  });
});

// The compiler itself fails: each row is one way it does. Whoever waited lets go and says that,
// never that the text is at fault, never that it has no mistakes.
//
// Why: before, a worker that did not load answered every request with an error the text pane
// showed as the text refused; Problems said "No problems"; a request never answered held the
// canvas locked until the next key (review of 2026-12-05). If it fails: a person is told their
// code is wrong, or fine, when the editor broke; or the canvas stays locked.
/** What the bridge throws for a request made for another compiler version: its own words. */
const OTHER_VERSION = (() => {
  try {
    compile_steps({ text: "", layout: null, version: "another" });
  } catch (e) {
    return e instanceof Error ? e.message : String(e);
  }
  throw new Error("the bridge answered a request made for another compiler");
})();
const WAYS: [string, (w: FakeWorker, m: Sent) => void, () => string][] = [
  ["its wasm did not load", (w, m) => w.onmessage?.({ data: { id: m.id, ok: false, error: "Failed to fetch", ms: 0, fatal: true, load: true } }), () => WORDS.notLoaded("Failed to fetch")],
  ["its worker failed", (w) => w.onerror?.({ message: "out of memory" }), () => WORDS.workerFailed("out of memory")],
  ["the wasm trapped", (w, m) => w.onmessage?.({ data: { id: m.id, ok: false, error: "unreachable", ms: 1, fatal: true } }), () => WORDS.stopped("unreachable")],
  ["it is another version than the page", (w, m) => w.onmessage?.({ data: { id: m.id, ok: false, error: OTHER_VERSION, ms: 1 } }), () => WORDS.otherVersion],
  ["it gives no answer", () => undefined, () => WORDS.tookTooLong],
];
const NO_ANSWER = WAYS[4][1];
/** For the row with no answer: a request is given under half a second, not minutes (long enough
 *  for the ones the test does answer). */
const patience = (way: (typeof WAYS)[number][1]) => {
  if (way !== NO_ANSWER) return;
  compiler.LIMITS.hangMinMs = 450;
  compiler.LIMITS.hangTimes = 0;
};
/** The next request of `op` meets `way`. */
async function meets(op: WorkerAsk["op"], way: (typeof WAYS)[number][1]) {
  await act(async () => {
    await tick();
    const w = FakeWorker.all.find((x) => !x.ended && x.waiting[0]?.ask.op === op)!;
    expect(w, `a ${op} waits`).toBeTruthy();
    const m = w.waiting.shift()!;
    // No answer: longer than a request is given (`patience`).
    if (way === NO_ANSWER) await tick(700);
    else way(w, m);
    await tick(20);
  });
  compiler.LIMITS.hangMinMs = 180_000;
}
describe("the compiler itself fails: who waited lets go and says so", () => {
  // The promise, not the words: each kind says what to do (all but a compiler that threw, whose
  // own error is what there is to say), and none names the code as the cause.
  it("each kind of failure says to try again or to reload", () => {
    for (const [how, , why] of WAYS) if (how !== "the wasm trapped") expect(why(), how).toMatch(/Try again|Reload the page/);
    for (const [how, , why] of WAYS) expect(WORDS.failed(why()), how).toContain("not a mistake in your code");
    for (const [how, , why] of WAYS) expect(WORDS.failedProblems(why()), how).toContain("not a mistake in your code");
  });
  for (const [how, way, why] of WAYS) {
    for (const at of ["compile", "check"] as const) {
      it(`${how}, at the text's ${at === "compile" ? "steps" : "check"}: the canvas shows the flow's own steps, and the pane says the compiler stopped`, async () => {
        const { seen } = await opened();
        const before = seen.nodes;
        patience(way);
        await typed(seen, LOUDER);
        if (at === "check") expect(await answer("compile")).toBe(true);
        await meets(at, way);
        expect(seen.pane!.held).toBe("failed");
        expect(seen.pane!.pane.status).toBe(`${WORDS.failed(why())} ${WORDS.heldFailed}`);
        expect(seen.pane!.pane.status).toContain("not a mistake in your code");
        expect(seen.drawn[seen.drawn.length - 1]).toBeNull();
        expect(seen.nodes).toBe(before);
        expect(seen.flow!.text.value).toBe(LOUDER);
        // Typed again, it is asked again, of a worker that answers.
        await typed(seen, LOUDEST);
        await drain();
        expect(seen.pane!.locked).toBe(false);
        expect(seen.flow!.text.synced).toBe(LOUDEST);
      });
    }
    it(`${how}: Problems says the code could not be checked, not that it has no problems`, async () => {
      await opened();
      const seen: { bottom: Bottom | null } = { bottom: null };
      patience(way);
      showBelow(seen)(LOUDER);
      await act(async () => {
        await tick(300);
      });
      expect(seen.bottom!.pending).toBe(true);
      await meets("compile", way);
      expect(seen.bottom!.pending).toBe(false);
      expect(seen.bottom!.problems).toEqual([]);
      expect(seen.bottom!.failed).toBe(WORDS.failedProblems(why()));
    });
  }

  it("the canvas written as text: the compiler failing leaves the text there was, and says the canvas is the newer side", async () => {
    const { seen } = await opened();
    const text = seen.flow!.text.value;
    act(() => seen.setNodes!(greetingChanged(seen.nodes)));
    await act(async () => {
      await tick(20);
    });
    await meets("print", WAYS[1][1]);
    expect(seen.flow!.text.value).toBe(text);
    expect(seen.pane!.pane.status).toBe(WORDS.staleCode(WORDS.workerFailed("out of memory")));
  });

  // One rule for what a failure says (the owner's, approved 2026-12-13): "Try again" only where something
  // beside the sentence does that; "the graph still shows the last working version" only where
  // the graph is the older side. If it fails: a person is told to press what is not there, or
  // that their graph change is not shown when it is.
  it("a sentence offers Try again only where a button or an action beside it asks again", () => {
    for (const [how, , why] of WAYS) {
      // What the graph declares is asked again (a button beside it, a save or a deploy pressed
      // again: canvasFacts.test.tsx) where it got no answer in time, and only there.
      const offers = why() === WORDS.tookTooLong;
      expect(WORDS.failedGraph(why()).includes("Try again"), how).toBe(offers);
      expect(WORDS.notSavedGraph(why()).includes("Try again"), how).toBe(offers);
      // The graph is the newer side there: never said to be the last working version.
      expect(WORDS.staleCode(why()), how).not.toContain("last working version");
      expect(WORDS.staleCode(why()), how).toContain("Your change on the graph is kept");
    }
  });
});

describe("a request given up is not met by the same limit again", () => {
  it("asked again, it is given twice as long", async () => {
    const { seen } = await opened();
    compiler.LIMITS.hangMinMs = 400;
    compiler.LIMITS.hangTimes = 0;
    try {
      await typed(seen, LOUDER);
      await act(async () => {
        await tick(500);
      });
      expect(seen.pane!.held).toBe("failed");
      expect(seen.pane!.pane.status).toContain(WORDS.failed(WORDS.tookTooLong));
      // The same code asked again (typed over and back): still waited for after the first limit.
      act(() => seen.pane!.pane.onEdit(LOUDER, true));
      await act(async () => {
        await tick(550);
      });
      expect(seen.pane!.held).toBeNull();
      await act(async () => {
        await tick(450);
      });
      expect(seen.pane!.held).toBe("failed");
      expect(seen.pane!.pane.status).toContain(WORDS.failed(WORDS.tookTooLong));
    } finally {
      compiler.LIMITS.hangMinMs = 180_000;
      compiler.LIMITS.hangTimes = 10;
    }
  });

  it("a request expected to take long is given ten times that, not the floor", async () => {
    const { seen } = await opened();
    // The floor alone would give it up at once.
    compiler.LIMITS.hangMinMs = 1;
    // Each kind of request was seen to take 60 ms at this size, so each is expected to
    // (compileTimes.ts) and is given 600 ms.
    const times = await import("./compileTimes");
    for (const op of ["compile", "check", "whole", "print"]) times.recordMs(op, LOUDER.length, 60, null);
    try {
      await typed(seen, LOUDER);
      // Answered within that, long after the floor, it is taken.
      await drain();
      expect(seen.pane!.locked).toBe(false);
    } finally {
      compiler.LIMITS.hangMinMs = 180_000;
    }
  });
});

// One rule for both directions: whichever side is being translated, the other takes no edit.
// While the canvas is written as text the text takes none (the owner's "Lock the code",
// 2026-12-05), as the canvas takes none while typed text is worked on (above).
//
// Why: a canvas change starts its text being written (seconds on a large flow: 46 s seen on a
// 2,000-node one). Code typed meanwhile was typed over the old code, which still spelled the
// canvas as it was before the change: taken, it put the deleted wire back (or dropped the added
// node, or the changed value) without a word.
//
// If it fails: a person's canvas edit is undone by what they typed while "Updating the code…"
// showed, or the text stays locked after the writing ended.
describe("while the canvas is written as text, the text takes no edit", () => {
  const rewriting = async (seen: Seen, change: (typeof CHANGES)[number][1]) => {
    const to = change(seen.nodes, seen.edges);
    act(() => {
      seen.setNodes!(to.nodes);
      seen.setEdges!(to.edges);
    });
    await act(async () => {
      await tick(20);
    });
    return to;
  };
  for (const [what, change] of CHANGES) {
    it(`${what}: typing during the writing changes nothing; then the canvas change and its text are both there`, async () => {
      const { seen } = await opened();
      const before = seen.flow!.text.value;
      const to = await rewriting(seen, change);
      // The flow's text as the canvas change left it: the very object, until it is written again.
      const textBefore = seen.flow!.text;
      // A change that is no change to the text (a move) writes nothing and locks nothing.
      if (!waitingOps().includes("print")) {
        expect(seen.pane!.pane.readOnly).toBe(false);
        expect(seen.flow!.text.value).toBe(before);
        return;
      }
      expect(seen.pane!.pane.readOnly).toBe(true);
      expect(seen.pane!.pane.status).toBe(WORDS.writing);
      // Typed, pasted, formatted, undone: whatever reaches the pane as an edit.
      act(() => seen.pane!.pane.onEdit(LOUDER, false));
      act(() => seen.pane!.pane.onEdit(LOUDER, true));
      expect(seen.flow!.text.value).toBe(before);
      expect(seen.flow!.text).toBe(textBefore);
      expect(seen.pane!.locked).toBe(false);
      expect(waitingOps()).not.toContain("compile");
      expect(await answer("print")).toBe(true);
      await act(async () => {
        await tick(350);
      });
      // The canvas change is there, the text is of that canvas, and it takes edits again.
      expect(seen.nodes).toBe(to.nodes);
      expect(seen.edges).toBe(to.edges);
      expect(seen.flow!.text.key).not.toBe(textBefore.key);
      expect(seen.flow!.text.key).toContain(structuralKey(to.nodes, to.edges).slice(0, 40));
      expect(seen.flow!.text.value).not.toBe(LOUDER);
      expect(seen.pane!.pane.readOnly).toBe(false);
      expect(waitingOps()).not.toContain("compile");
    });
  }

  // The writing failed (the compiler, not the canvas): the text is older than the canvas, so by
  // the same rule it takes no edit until it is the canvas's. Why: unlocked, an edit typed in the
  // old text had its steps laid over the canvas, and the change made there was gone without a
  // word (review of 2026-12-07). If it fails: a wire deleted on a big flow comes back after the
  // next key typed in the code.
  /** The canvas changed, its writing failed `way`: the pane holds the text from before. */
  const failedWriting = async (way: (typeof WAYS)[number][1]) => {
    const { seen, show } = await opened();
    const before = { text: seen.flow!.text, nodes: seen.nodes, edges: seen.edges };
    patience(way);
    const to = await rewriting(seen, greeting);
    expect(seen.pane!.pane.readOnly).toBe(true);
    await meets("print", way);
    return { seen, show, before, to };
  };
  const isStale = (seen: Seen, before: { text: FlowMeta["text"] }, to: { nodes: PrimitiveNodeType[] }, why: string) => {
    expect(seen.pane!.pane.readOnly).toBe(true);
    expect(seen.pane!.pane.status).toBe(WORDS.staleCode(why));
    // Try again is beside the sentence: it asks the writing again.
    expect(typeof seen.pane!.pane.onRetry).toBe("function");
    // The canvas is the newer side: its change is there and it is not locked.
    expect(seen.nodes).toBe(to.nodes);
    expect(seen.pane!.locked).toBe(false);
    expect(seen.flow!.text).toBe(before.text);
  };
  for (const [how, way, why] of WAYS) {
    it(`${how} during the writing: the text stays locked and says the canvas is newer; typing changes nothing, on the canvas least of all`, async () => {
      const { seen, before, to } = await failedWriting(way);
      isStale(seen, before, to, why());
      // Typed, formatted, pasted: whatever reaches the pane as an edit.
      act(() => seen.pane!.pane.onEdit(LOUDER, false));
      act(() => seen.pane!.pane.onEdit(LOUDER, true));
      await act(async () => {
        await tick(350);
      });
      expect(waitingOps()).not.toContain("compile");
      await drain();
      isStale(seen, before, to, why());
    });

    it(`${how} during the writing, then Try again: written by a compiler that answers, the text is the canvas's and takes edits`, async () => {
      const { seen, to } = await failedWriting(way);
      act(() => seen.pane!.pane.onRetry!());
      await act(async () => {
        await tick(20);
      });
      expect(seen.pane!.pane.readOnly).toBe(true);
      expect(seen.pane!.pane.status).toBe(WORDS.writing);
      expect(await answer("print")).toBe(true);
      expect(seen.pane!.pane.readOnly).toBe(false);
      expect(seen.pane!.pane.onRetry).toBeUndefined();
      expect(seen.pane!.pane.status).not.toContain("locked");
      expect(seen.nodes).toBe(to.nodes);
      expect(seen.flow!.text.value).toContain("Hi, ");
    });
  }

  it("a writing that failed, then Try again failing again: still locked, said again", async () => {
    const { seen, before, to } = await failedWriting(WAYS[1][1]);
    act(() => seen.pane!.pane.onRetry!());
    await act(async () => {
      await tick(20);
    });
    await meets("print", WAYS[1][1]);
    isStale(seen, before, to, WAYS[1][2]());
  });

  it("a writing that failed, then the canvas change undone: the text is that canvas's again, unlocked with nothing asked", async () => {
    const { seen, before } = await failedWriting(WAYS[1][1]);
    act(() => {
      seen.setNodes!(before.nodes);
      seen.setEdges!(before.edges);
    });
    await act(async () => {
      await tick(20);
    });
    expect(seen.pane!.pane.readOnly).toBe(false);
    expect(seen.pane!.pane.onRetry).toBeUndefined();
    expect(waitingOps()).not.toContain("print");
    expect(seen.flow!.text).toBe(before.text);
    expect(seen.pane!.pane.status).toBe("");
  });

  it("a writing that failed, then another canvas change: written again for the canvas as it is", async () => {
    const { seen } = await failedWriting(WAYS[1][1]);
    const again = CHANGES[4][1](seen.nodes, seen.edges);
    act(() => {
      seen.setNodes!(again.nodes);
      seen.setEdges!(again.edges);
    });
    await act(async () => {
      await tick(20);
    });
    expect(seen.pane!.pane.readOnly).toBe(true);
    expect(seen.pane!.pane.status).toBe(WORDS.writing);
    await drain();
    expect(seen.pane!.pane.readOnly).toBe(false);
    expect(seen.flow!.text.key).toBe(syncKeyOf(seen.nodes, seen.edges, seen.flow!.settings, seen.flow!.name));
  });

  for (const [away, leave, back] of [
    ["another tab", (show: Show) => show(2), (show: Show) => show(1)],
    ["View", (show: Show) => show(1, true), (show: Show) => show(1)],
    ["the pane closed and opened", (_: Show, seen: Seen) => act(() => seen.pane!.toggle()), (_: Show, seen: Seen) => act(() => seen.pane!.toggle())],
  ] as const) {
    it(`a writing that failed, then ${away} and back: the writing is asked again, never an unlocked old text`, async () => {
      const { seen, show, to } = await failedWriting(WAYS[1][1]);
      leave(show, seen);
      await act(async () => {
        await tick(20);
      });
      back(show, seen);
      await act(async () => {
        await tick(20);
      });
      expect(seen.pane!.pane.readOnly).toBe(true);
      expect(waitingOps()).toContain("print");
      expect(await answer("print")).toBe(true);
      expect(seen.pane!.pane.readOnly).toBe(false);
      expect(seen.nodes).toBe(to.nodes);
      expect(seen.flow!.text.value).toContain("Hi, ");
    });
  }

  // The window itself: a key typed in the very render the text becomes (or comes back as) an
  // older one, before the writing is asked. Why: what failed was kept as one value for all tabs
  // and read-only followed flags an effect sets, so for one render the old text took a key, and
  // its steps were laid over the canvas (review of 2026-12-07).
  it("a writing that failed, another tab's writing succeeding, then back and a key typed in the render it comes back in: nothing is taken", async () => {
    const { seen, show, before, to } = await failedWriting(WAYS[1][1]);
    show(2);
    await act(async () => {
      await tick(20);
    });
    await rewriting(seen, greeting);
    expect(await answer("print")).toBe(true);
    expect(seen.pane!.pane.readOnly).toBe(false);
    seen.typeInWindow = true;
    show(1);
    // (Not the pause after typing: a key that was taken locks the canvas at once, looked at below.)
    await act(async () => {
      await tick(20);
    });
    seen.typeInWindow = false;
    // The very graph the other tab's writing was of: a graph state is written once, whoever
    // asks, so its code is had at once from what was kept. The key typed in the render before
    // it is not taken.
    expect(seen.flow!.text).not.toBe(before.text);
    expect(seen.flow!.text.value).not.toBe(LOUDER);
    expect(seen.flow!.text.typed).toBe(false);
    expect(seen.nodes).toBe(to.nodes);
    expect(seen.pane!.locked).toBe(false);
    expect(waitingOps()).not.toContain("compile");
    expect(waitingOps()).not.toContain("print");
    await drain();
    expect(seen.pane!.pane.readOnly).toBe(false);
    expect(seen.nodes).toBe(to.nodes);
    expect(seen.flow!.text.value).toContain("Hi, ");
  });

  it("a writing that failed, then another canvas change and a key typed in the render it lands in: nothing is taken, the text is written for the canvas as it is", async () => {
    const { seen, before } = await failedWriting(WAYS[1][1]);
    const again = CHANGES[4][1](seen.nodes, seen.edges);
    seen.typeInWindow = true;
    act(() => {
      seen.setNodes!(again.nodes);
      seen.setEdges!(again.edges);
    });
    // (Not the pause after typing: a key that was taken locks the canvas at once, looked at below.)
    await act(async () => {
      await tick(20);
    });
    seen.typeInWindow = false;
    expect(seen.flow!.text).toBe(before.text);
    expect(seen.nodes).toBe(again.nodes);
    expect(seen.pane!.locked).toBe(false);
    expect(waitingOps()).not.toContain("compile");
    await drain();
    expect(seen.pane!.pane.readOnly).toBe(false);
    expect(seen.nodes).toBe(again.nodes);
    expect(seen.flow!.text.key).toBe(syncKeyOf(seen.nodes, seen.edges, seen.flow!.settings, seen.flow!.name));
  });

  it("a canvas change and a key typed in the render it lands in, before its writing is asked: nothing is taken", async () => {
    const { seen } = await opened();
    const before = seen.flow!.text;
    seen.typeInWindow = true;
    const to = await rewriting(seen, greeting);
    seen.typeInWindow = false;
    expect(seen.flow!.text).toBe(before);
    expect(seen.pane!.locked).toBe(false);
    expect(waitingOps()).not.toContain("compile");
    expect(await answer("print")).toBe(true);
    expect(seen.nodes).toBe(to.nodes);
    expect(seen.flow!.text.value).toContain("Hi, ");
  });

  it("a tab left during the writing: the other tab's text is not locked; come back to, it is written again", async () => {
    const { seen, show } = await opened();
    const to = await rewriting(seen, greeting);
    expect(seen.pane!.pane.readOnly).toBe(true);
    show(2);
    await act(async () => {
      await tick(20);
    });
    expect(seen.pane!.pane.readOnly).toBe(false);
    expect(waitingOps()).not.toContain("print");
    show(1);
    await act(async () => {
      await tick(20);
    });
    expect(seen.pane!.pane.readOnly).toBe(true);
    expect(await answer("print")).toBe(true);
    expect(seen.pane!.pane.readOnly).toBe(false);
    expect(seen.nodes).toBe(to.nodes);
    expect(seen.flow!.text.value).toContain("Hi, ");
  });

  // An edit the pane drops while the text is written is said (the owner's, 2026-12-13: "Yes,
  // say it"; the pane tells each way an edit is dropped, droppedEdits.test.tsx): in place of the
  // writing's line, and kept a while once the text takes edits, to be read, where nothing else is
  // said; an edit taken ends it.
  // Not where the writing failed (the code is said to be locked there) nor in view (said read
  // only), nor in another tab. If it fails: a paste just after a flow opened is lost unsaid, or
  // the line stays where nothing was dropped.
  it("an edit dropped during the writing is said, and kept a while once the text takes edits", async () => {
    const { seen } = await opened();
    await rewriting(seen, greeting);
    expect(seen.pane!.pane.status).toBe(WORDS.writing);
    act(() => seen.pane!.pane.onDropped());
    expect(seen.pane!.pane.readOnly).toBe(true);
    expect(seen.pane!.pane.status).toBe(WORDS.editDropped);
    // This writing drops the sample's comments and says so: once the text takes edits, a line of
    // its own is not hidden by this one.
    expect(await answer("print")).toBe(true);
    expect(seen.pane!.pane.status).toContain("comment");
    // The next drops none: the line said alone, and kept.
    await rewriting(seen, CHANGES[4][1]);
    expect(seen.pane!.pane.status).toBe(WORDS.writing);
    act(() => seen.pane!.pane.onDropped());
    expect(seen.pane!.pane.status).toBe(WORDS.editDropped);
    // Its writing answered, and what else waits (what the canvas stands for).
    await drain();
    expect(seen.pane!.pane.readOnly).toBe(false);
    expect(seen.pane!.pane.status).toBe(WORDS.editDropped);
    await act(async () => {
      await tick(DROPPED_KEPT_MS / 2);
    });
    expect(seen.pane!.pane.status).toBe(WORDS.editDropped);
    await act(async () => {
      await tick(DROPPED_KEPT_MS / 2 + 100);
    });
    expect(seen.pane!.pane.status).toBe("");
  });

  it("an edit dropped during the writing, then one taken: the line is over at once", async () => {
    const { seen } = await opened();
    await rewriting(seen, greeting);
    act(() => seen.pane!.pane.onDropped());
    expect(await answer("print")).toBe(true);
    act(() => seen.pane!.pane.onEdit(LOUDER, false));
    expect(seen.pane!.pane.status).not.toBe(WORDS.editDropped);
  });

  it("an edit dropped where nothing is written says nothing: taking edits, in view, a writing that failed, another tab", async () => {
    const { seen, show } = await opened();
    act(() => seen.pane!.pane.onDropped());
    expect(seen.pane!.pane.status).toBe("");
    show(1, true);
    expect(seen.pane!.pane.readOnly).toBe(true);
    act(() => seen.pane!.pane.onDropped());
    expect(seen.pane!.pane.status).not.toBe(WORDS.editDropped);
    show(1);
    await rewriting(seen, greeting);
    act(() => seen.pane!.pane.onDropped());
    show(2);
    expect(seen.pane!.pane.status).not.toBe(WORDS.editDropped);
    act(() => root!.unmount());
    root = null;

    const failed = await failedWriting(WAYS[1][1]);
    act(() => failed.seen.pane!.pane.onDropped());
    isStale(failed.seen, failed.before, failed.to, WAYS[1][2]());
  });
});

// The same rule, for as long as it holds: the canvas takes no edit while the pane holds typed text
// that was not taken, whatever the reason (the owner's "Keep it locked", 2026-12-06): a text with
// a mistake, one the check refuses, one the compiler failed on.
//
// Why: with the canvas free after a refusal, a change made on it wrote the text again from the
// canvas, and what the person had typed was gone without a word (second review, 1's variant and 6).
//
// What is held here is what the hook says and does: `locked` (all the canvas's own handlers and
// its panels are shut by it, App.tsx: tried by hand, not here), why (`held`), that a change which
// gets through all the same writes nothing over the typing, and every way out.
// If it fails: typed code is lost to a canvas edit, or the canvas stays locked with no way on.
describe("typed text that was not taken keeps the canvas locked, and every way out works", () => {
  type Hold = "mistake" | "failed";
  const HOLDS: [string, Hold, string, (seen: Seen) => Promise<void>][] = [
    ["a text with a mistake", "mistake", MISTAKE, async (seen) => {
      await typed(seen, MISTAKE);
      expect(await answer("compile")).toBe(true);
    }],
    ["a text the check refuses", "mistake", REFUSED, async (seen) => {
      await typed(seen, REFUSED);
      expect(await answer("compile")).toBe(true);
      expect(await answer("check")).toBe(true);
    }],
    ["a text the compiler failed on, at its steps", "failed", LOUDER, async (seen) => {
      await typed(seen, LOUDER);
      await meets("compile", WAYS[1][1]);
    }],
    ["a text the compiler failed on, at its check", "failed", LOUDER, async (seen) => {
      await typed(seen, LOUDER);
      expect(await answer("compile")).toBe(true);
      await meets("check", WAYS[2][1]);
    }],
  ];
  const isHeld = (seen: Seen, why: Hold, text: string) => {
    expect(seen.pane!.locked).toBe(true);
    expect(seen.pane!.held).toBe(why);
    expect(seen.pane!.pane.status).toContain(why === "mistake" ? WORDS.heldMistake : WORDS.heldFailed);
    expect(typeof seen.pane!.pane.onRetry).toBe(why === "failed" ? "function" : "undefined");
    // Back to the text taken last: offered by the pane and by the canvas, for every hold.
    expect(typeof seen.pane!.pane.onBack).toBe("function");
    expect(typeof seen.pane!.back).toBe("function");
    expect(seen.flow!.text.value).toBe(text);
    expect(seen.drawn[seen.drawn.length - 1] ?? null).toBeNull();
  };
  const free = (seen: Seen) => {
    expect(seen.pane!.locked).toBe(false);
    expect(seen.pane!.held).toBeNull();
    expect(seen.pane!.pane.onRetry).toBeUndefined();
    expect(seen.pane!.pane.onBack).toBeUndefined();
    expect(seen.pane!.back).toBeUndefined();
  };

  for (const [which, why, text, hold] of HOLDS) {
    describe(which, () => {
      for (const [what, change] of CHANGES) {
        it(`${what}, should it get through: the typed text is still there, nothing writes over it, the canvas still locked`, async () => {
          const { seen } = await opened();
          await hold(seen);
          isHeld(seen, why, text);
          const to = change(seen.nodes, seen.edges);
          act(() => {
            seen.setNodes!(to.nodes);
            seen.setEdges!(to.edges);
          });
          await act(async () => {
            await tick(20);
          });
          expect(waitingOps()).not.toContain("print");
          await drain();
          isHeld(seen, why, text);
        });
      }

      it("the text fixed: taken, and the canvas is its own again", async () => {
        const { seen } = await opened();
        await hold(seen);
        isHeld(seen, why, text);
        await typed(seen, LOUDEST);
        await drain();
        free(seen);
        expect(seen.flow!.text.synced).toBe(LOUDEST);
        expect(names(seen.nodes)).toContain("uppercase");
        expect(seen.pane!.pane.status).toBe("");
      });

      it("the typing undone, back to the text taken last: unlocked, the canvas as it was", async () => {
        const { seen } = await opened();
        const before = { nodes: seen.nodes, text: seen.flow!.text.value! };
        await hold(seen);
        isHeld(seen, why, text);
        await typed(seen, before.text);
        await drain();
        free(seen);
        // The same steps (laid again from the text, so not the very objects).
        expect(names(seen.nodes)).toEqual(names(before.nodes));
        expect(seen.flow!.text.value).toBe(before.text);
        expect(seen.flow!.text.synced).toBe(before.text);
        expect(seen.pane!.pane.status).toBe("");
      });

      for (const [from, press] of [
        ["the pane's", (seen: Seen) => seen.pane!.pane.onBack!()],
        ["the canvas's", (seen: Seen) => seen.pane!.back!()],
      ] as const) {
        it(`Back to the working code (${from}): at once the text taken last, as it was before the typing, with nothing asked of the compiler`, async () => {
          const { seen } = await opened();
          const before = { text: seen.flow!.text, nodes: seen.nodes, edges: seen.edges };
          await hold(seen);
          isHeld(seen, why, text);
          const asked = FakeWorker.all.length;
          const waiting = waitingOps().length;
          act(() => press(seen));
          // At once: no pause, no compile to wait for (the way out where the compiler fails too).
          free(seen);
          expect(seen.flow!.text).toEqual(before.text);
          expect(seen.pane!.pane.text).toBe(before.text.value);
          expect(seen.pane!.pane.status).toBe("");
          // The canvas is the very one it was: nothing was laid over it.
          expect(seen.nodes).toBe(before.nodes);
          expect(seen.edges).toBe(before.edges);
          await act(async () => {
            await tick(400);
          });
          expect(waitingOps().length).toBe(waiting);
          expect(FakeWorker.all.length).toBe(asked);
          free(seen);
          // What was let go comes back as typing (the pane's undo): locked again, and asked.
          await typed(seen, text);
          expect(seen.flow!.text.value).toBe(text);
          expect(seen.pane!.locked).toBe(true);
          await drain();
          // A mistake is one still; a text the compiler had failed on is taken now it answers.
          if (why === "mistake") isHeld(seen, why, text);
          else free(seen);
        });
      }

      it("Back to the working code on a canvas that changed all the same while locked: the text is written again from it", async () => {
        const { seen } = await opened();
        await hold(seen);
        const to = CHANGES[0][1](seen.nodes, seen.edges);
        act(() => {
          seen.setNodes!(to.nodes);
          seen.setEdges!(to.edges);
        });
        await drain();
        isHeld(seen, why, text);
        act(() => seen.pane!.back!());
        await drain();
        free(seen);
        // The text is the changed canvas's own (written from it, or none where it can't be).
        expect(seen.flow!.text.value).toBe(seen.flow!.text.synced);
        expect(seen.flow!.text.value).not.toBe(text);
        expect(seen.flow!.text.key).toBe(syncKeyOf(seen.nodes, seen.edges, seen.flow!.settings, seen.flow!.name));
      });

      it("Format (a text in its canonical form, no pause): taken", async () => {
        const { seen } = await opened();
        await hold(seen);
        isHeld(seen, why, text);
        act(() => seen.pane!.pane.onEdit(LOUDEST, true));
        await drain();
        free(seen);
        expect(seen.flow!.text.synced).toBe(LOUDEST);
      });

      for (const [away, leave, back] of [
        ["another tab", (show: Show) => show(2), (show: Show) => show(1)],
        ["View", (show: Show) => show(1, true), (show: Show) => show(1)],
      ] as const) {
        it(`${away} and back: not locked there; back, the text is there and asked again`, async () => {
          const { seen, show } = await opened();
          await hold(seen);
          isHeld(seen, why, text);
          leave(show);
          await drain();
          free(seen);
          back(show);
          expect(seen.flow!.text.value).toBe(text);
          expect(seen.pane!.locked).toBe(true);
          await drain();
          if (why === "mistake") return isHeld(seen, why, text);
          // The compiler answers this time: asking again was the way on.
          free(seen);
          expect(seen.flow!.text.synced).toBe(text);
        });
      }

      it("the pane closed and opened: still locked, and the canvas still says why", async () => {
        const { seen } = await opened();
        await hold(seen);
        act(() => seen.pane!.toggle());
        expect(seen.pane!.open).toBe(false);
        expect(seen.pane!.locked).toBe(true);
        expect(seen.pane!.held).toBe(why);
        act(() => seen.pane!.toggle());
        await drain();
        isHeld(seen, why, text);
      });

      it("the flow saved and opened again: what was not taken is not kept with it, so it opens unlocked", async () => {
        const { seen } = await opened();
        await hold(seen);
        isHeld(seen, why, text);
        expect(sourceToSave(seen.flow!.text, seen.flow!.text.key)).toBeNull();
      });

      if (why === "failed")
        it("Try again: asked again of a compiler that answers, taken", async () => {
          const { seen } = await opened();
          await hold(seen);
          isHeld(seen, why, text);
          act(() => seen.pane!.pane.onRetry!());
          expect(seen.pane!.locked).toBe(true);
          expect(seen.pane!.held).toBeNull();
          await drain();
          free(seen);
          expect(seen.flow!.text.synced).toBe(text);
        });
      else
        it("the same mistake typed again: still locked, said again", async () => {
          const { seen } = await opened();
          await hold(seen);
          await typed(seen, `${text}\n`);
          await drain();
          isHeld(seen, why, `${text}\n`);
        });
    });
  }

  it("a pane that never held a text (a canvas that can't be written as text), typed in and emptied: not locked", async () => {
    const { seen } = await opened({ empty: true });
    expect(seen.flow!.text.value).toBeNull();
    await typed(seen, "x");
    await drain();
    expect(seen.pane!.locked).toBe(true);
    // No text was ever taken: there is no working code to go back to, and none is offered.
    expect(seen.pane!.held).not.toBeNull();
    expect(seen.pane!.back).toBeUndefined();
    expect(seen.pane!.pane.onBack).toBeUndefined();
    await typed(seen, "");
    await drain();
    free(seen);
  });
});

// Guards: whatever answer arrives for the request asked last, nothing is left waiting on it.
// Why: its steps arriving when the pane no longer held its text (the text was written over
// meanwhile) returned without settling: "Working on your code" stayed, and the canvas locked,
// until the next key (review of 2026-12-07). The state is put here by hand: no sequence of real
// events was found that reaches it (an edit that lands before the canvas change's effect keeps
// the text and is taken; the pane is read only once the writing is asked).
// If it fails: the canvas stays locked with no work in flight and no way out but typing.
describe("an answer for a text the pane no longer holds leaves nothing waiting", () => {
  for (const at of ["its steps", "its verdict"] as const) {
    it(`the pane's text replaced while ${at} are worked out: once answered, the canvas is free`, async () => {
      const { seen } = await opened();
      const before = seen.flow!.text.value!;
      await typed(seen, LOUDER);
      if (at === "its verdict") expect(await answer("compile")).toBe(true);
      // The pane's text is the taken one again, by no edit (as a writing that got through would).
      act(() => seen.setFlow!((m) => ({ ...m, text: { ...m.text, value: before } })));
      // The pane holds the code taken last and nothing typed: the canvas is free from that
      // render, whatever is still in flight (the lock is read from what the pane holds).
      expect(seen.pane!.locked).toBe(false);
      await drain();
      expect(seen.pane!.locked).toBe(false);
      expect(seen.pane!.behind).toBe(false);
      expect(seen.flow!.text.value).toBe(before);
      expect(seen.drawn[seen.drawn.length - 1] ?? null).toBeNull();
    });
  }
});

describe("nothing is held when idle", () => {
  it("the long lane's worker is ended once nothing was asked of it for a while, and the next request starts one", async () => {
    const { seen } = await opened();
    await typed(seen, LOUDER);
    expect(await answer("compile")).toBe(true);
    // From here on the worker is kept a moment, not a minute.
    compiler.LIMITS.idleEndMs = 150;
    expect(await answer("check")).toBe(true);
    expect(seen.pane!.locked).toBe(false);
    expect(FakeWorker.all.filter((w) => !w.ended)).toHaveLength(1);
    await act(async () => {
      await tick(300);
    });
    expect(FakeWorker.all.filter((w) => !w.ended)).toHaveLength(0);
    await typed(seen, LOUDEST);
    await drain();
    expect(seen.pane!.locked).toBe(false);
    expect(seen.flow!.text.synced).toBe(LOUDEST);
  });
});
