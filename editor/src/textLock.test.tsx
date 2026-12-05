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
import { join } from "node:path";
import { act, useCallback, useRef, useState } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import type { Edge } from "@xyflow/react";
import { Evaluator, check_text, compile_checked, compile_steps, compiler_version, initSync } from "../wasm/holon_wasm.js";
import type { WorkerAsk, WorkerSaid } from "./compileWorker";
import type { PrimitiveNodeType } from "./PrimitiveNode";
import { structuralKey } from "./flowDoc";
import { WORDS } from "./compilingWords";
import { buildSample, samples } from "./samples";
import { tabFromDocument, type FlowMeta, type TabState } from "./tabs";
import type { useTextPane as UseTextPane } from "./useTextPane";

const WASM = readFileSync(join(process.cwd(), "wasm", "holon_wasm_bg.wasm"));
initSync({ module: WASM });

beforeAll(() => {
  (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
});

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
      return ev.print_holon(ask.name ?? undefined, JSON.parse(ask.doc), ask.names, ask.bindings ?? undefined);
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
        w.onmessage?.({ data: { id: m.id, ok: false, error: e instanceof Error ? e.message : String(e), ms: 1, build: "one" } });
      }
      done = true;
    }
    await tick();
  });
  return done;
}
const waitingOps = () => FakeWorker.all.filter((w) => !w.ended).flatMap((w) => w.waiting.map((m) => m.ask.op));

type Pane = ReturnType<typeof UseTextPane>;
type Seen = { pane: Pane | null; flow: FlowMeta | null; nodes: PrimitiveNodeType[]; edges: Edge[]; drawn: ({ nodes: PrimitiveNodeType[]; edges: Edge[] } | null)[]; setNodes: ((ns: PrimitiveNodeType[]) => void) | null; setEdges: ((es: Edge[]) => void) | null };

function probeOf(useTextPane: typeof UseTextPane) {
  return function Probe({ tab, ev, seen, tabId }: { tab: TabState; ev: Evaluator; seen: Seen; tabId: number }) {
    const [flow, setFlowState] = useState<FlowMeta>(tab.meta);
    const setFlow = useCallback((u: (m: FlowMeta) => FlowMeta) => setFlowState(u), []);
    const [nodes, setNodesState] = useState<PrimitiveNodeType[]>(tab.nodes);
    const [edges, setEdges] = useState<Edge[]>(tab.edges);
    const live = useRef<{ nodes: PrimitiveNodeType[]; edges: Edge[] }>({ nodes, edges });
    live.current = { nodes, edges };
    const setNodes = useCallback((u: PrimitiveNodeType[] | ((ns: PrimitiveNodeType[]) => PrimitiveNodeType[])) => setNodesState((ns) => (typeof u === "function" ? u(ns) : u)), []);
    const idRef = useRef(tab.idCounter);
    const onCandidate = useCallback((d: { nodes: PrimitiveNodeType[]; edges: Edge[] } | null) => void seen.drawn.push(d), [seen]);
    seen.pane = useTextPane({ flow, setFlow, nodes, edges, canvasKey: structuralKey(nodes, edges), live, setNodes, setEdges, ev, idRef, viewing: false, run: null, onPick: () => undefined, tabId, onCandidate });
    seen.flow = flow;
    seen.nodes = nodes;
    seen.edges = edges;
    seen.setNodes = setNodes;
    seen.setEdges = setEdges;
    return null;
  };
}

const HELLO = samples().find((s) => s.name === "hello-api")!;
/** The sample with one call more: a canvas with one node more. */
const LOUDER = 'import { flow, route, uppercase } from "holon"\n\nflow("hello-api", { port: 8101 })\n\nroute.get("/hello/:name", (req) => {\n  return uppercase(`Hello, ${req.params.name}`)\n})\n';
/** A text that lowers and that the write-back check refuses (holon-author's on_par.rs, OWED). */
const REFUSED = 'import { action, flow } from "holon"\nimport { go } from "flow:me"\n\nflow("me")\n\nexport const go = action(async (input) => {\n  const r = await go(input)\n  return r\n})\n';
const MISTAKE = 'import { flow, route } from "holon"\n\nflow("hello-api", { port: 8101 })\n\nroute.get("/hello/:name", (req) => nope)\n';

let root: Root | null = null;
afterEach(() => {
  act(() => root?.unmount());
  root = null;
  vi.unstubAllGlobals();
});

/** The sample's draft with its text open, in an editor whose compiles go to a worker. */
async function opened() {
  // The draft is built before there are workers: at once, on this thread.
  const ev = new Evaluator();
  const tab = tabFromDocument(HELLO.name, buildSample(HELLO, ev), false, ev);
  tab.meta.text = { ...tab.meta.text, open: true };
  expect(tab.meta.text.synced).toBe(tab.meta.text.value);
  FakeWorker.all = [];
  vi.resetModules();
  vi.stubGlobal("Worker", FakeWorker);
  (await import("../wasm/holon_wasm.js")).initSync({ module: WASM });
  const { useTextPane } = await import("./useTextPane");
  expect((await import("./compiler")).BACKGROUND).toBe(true);
  const Probe = probeOf(useTextPane);
  const seen: Seen = { pane: null, flow: null, nodes: [], edges: [], drawn: [], setNodes: null, setEdges: null };
  root = createRoot(document.createElement("div"));
  const show = (tabId: number) => act(() => root!.render(<Probe tab={tab} ev={ev} seen={seen} tabId={tabId} />));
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
    expect(seen.pane!.locked).toBe(false);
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

  it("a text with a mistake: nothing drawn, the mistake said, the canvas its own again", async () => {
    const { seen } = await opened();
    const before = seen.nodes;
    await typed(seen, MISTAKE);
    expect(await answer("compile")).toBe(true);
    expect(seen.pane!.locked).toBe(false);
    expect(seen.drawn.filter(Boolean)).toHaveLength(0);
    expect(seen.nodes).toBe(before);
    expect(seen.pane!.pane.status).toContain('unknown name "nope"');
  });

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
    const before = seen.nodes;
    await typed(seen, LOUDER);
    expect(await answer("compile")).toBe(true);
    expect(seen.drawn[seen.drawn.length - 1]).not.toBeNull();
    show(2);
    expect(seen.pane!.locked).toBe(false);
    expect(seen.drawn[seen.drawn.length - 1]).toBeNull();
    await answer("check");
    expect(seen.nodes).toBe(before);
    expect(seen.pane!.locked).toBe(false);
  });
});
