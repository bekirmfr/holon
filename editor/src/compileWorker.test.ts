// @vitest-environment node
// compileWorker.ts as it is, loaded with its `self` and its wasm fetch stood in: what it answers
// to a print, and what the page (compiler.ts) keeps of that. A file of its own, run under Node:
// the worker finds its wasm by a URL made from its own module's, as in a browser.

import { readFileSync } from "node:fs";
import { join } from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import { Evaluator, initSync } from "../wasm/holon_wasm.js";
import type { WorkerAsk, WorkerSaid } from "./compileWorker";
import { printed } from "./printed";
import { buildSample, samples } from "./samples";

const WASM = readFileSync(join(process.cwd(), "wasm", "holon_wasm_bg.wasm"));
initSync({ module: WASM });
const LONG = 30_000;

// ── the worker's own answer to a print ──────────────────────────────────────────────────────
// Guards: compileWorker.ts itself (not a stand-in's copy) says a print's refusal is the
// printer's verdict only when the printer refused the canvas, and not when the request could
// not be read. compiler.ts keeps only a verdict, for good under the canvas's key.
// If it fails: a refusal that says nothing of the canvas is kept and served again, or a large
// canvas the printer refuses is written again at every ask.
describe("the worker's own answer to a print says whether a refusal is the printer's verdict", () => {
  afterEach(() => vi.unstubAllGlobals());
  async function theWorker() {
    const said: WorkerSaid[] = [];
    const scope: { postMessage: (m: WorkerSaid) => void; onmessage: ((e: { data: { id: number; ask: WorkerAsk } }) => Promise<void>) | null } = { postMessage: (m) => said.push(m), onmessage: null };
    vi.resetModules();
    vi.stubGlobal("self", scope);
    // The wasm the worker fetches: these bytes (all the worker reads of the answer).
    vi.stubGlobal("fetch", async () => ({ arrayBuffer: async () => WASM.buffer.slice(WASM.byteOffset, WASM.byteOffset + WASM.byteLength) }));
    await import("./compileWorker");
    let id = 0;
    return async (ask: WorkerAsk) => {
      await scope.onmessage!({ data: { id: ++id, ask } });
      return said.find((m) => m.id === id)!;
    };
  }
  const printOf = (name: string, doc: unknown): WorkerAsk => ({ op: "print", name, doc: JSON.stringify(doc), names: {}, bindings: null, lines: true });

  it("a canvas written: its text; a canvas the printer refuses: a verdict; a request not read: no verdict", { timeout: LONG }, async () => {
    const ask = await theWorker();
    const ev = new Evaluator();
    const doc = buildSample(samples().find((s) => s.name === "hello-api")!, ev) as unknown as { nodes: { id: string }[]; edges: { source: string; target: string }[] };
    const written = await ask(printOf("hello-api", doc));
    if (!written.ok) throw new Error(`the worker answered: ${JSON.stringify(written)}`);
    // A graph the printer refuses: the sample with one node taken out, found by asking it.
    const refused = doc.nodes
      .map((gone) => ({ ...doc, nodes: doc.nodes.filter((n) => n !== gone), edges: doc.edges.filter((e) => e.source !== gone.id && e.target !== gone.id) }))
      .find((d) => {
        try {
          printed(ev, "hello-api", d, {}, undefined, false);
          return false;
        } catch {
          return true;
        }
      })!;
    const no = await ask(printOf("hello-api", refused));
    expect(no.ok).toBe(false);
    expect(no.ok === false && no.verdict).toBe(true);
    // A document the bridge can't read (a node's position not a number): no verdict.
    const unreadable = await ask(printOf("hello-api", { ...doc, nodes: doc.nodes.map((n, i) => (i === 0 ? { ...n, position: { x: null, y: 0 } } : n)) }));
    expect(unreadable.ok).toBe(false);
    expect(unreadable.ok === false && unreadable.verdict).not.toBe(true);
    // A request that is not a document at all.
    const unread = await ask({ op: "print", name: "hello-api", doc: "{", names: {}, bindings: null, lines: true });
    expect(unread.ok).toBe(false);
    expect(unread.ok === false && unread.verdict).not.toBe(true);
  });
});

// ── what the page keeps of the worker's refusals ────────────────────────────────────────────
// Guards: through compileWorker.ts's own lines and compiler.ts's keeping together: the
// printer's refusal of a canvas is kept under its key (asked again, it is had at once); a
// document the bridge can't read is not (asked again, as it is fixed, it is written).
// If it fails: a refusal that says nothing of the canvas is served again for a canvas that
// would be written, or a canvas the printer refuses is written again at every ask.
describe("the page keeps the printer's refusal, and not a document the bridge can't read", () => {
  afterEach(() => vi.unstubAllGlobals());
  async function withTheWorker() {
    // compileWorker.ts loaded as it is, answering every Worker the page starts (one at a time
    // here: a writing runs on the heavy lane alone).
    let current: { onmessage: ((e: { data: WorkerSaid }) => void) | null } | null = null;
    const scope: { postMessage: (m: WorkerSaid) => void; onmessage: ((e: { data: { id: number; ask: WorkerAsk } }) => Promise<void>) | null } = { postMessage: (m) => current?.onmessage?.({ data: m }), onmessage: null };
    vi.resetModules();
    vi.stubGlobal("self", scope);
    // The wasm the worker fetches: these bytes (all the worker reads of the answer).
    vi.stubGlobal("fetch", async () => ({ arrayBuffer: async () => WASM.buffer.slice(WASM.byteOffset, WASM.byteOffset + WASM.byteLength) }));
    await import("./compileWorker");
    class TheWorker {
      onmessage: ((e: { data: WorkerSaid }) => void) | null = null;
      onerror: ((e: unknown) => void) | null = null;
      postMessage(m: { id: number; ask: WorkerAsk }) {
        current = this;
        void scope.onmessage!({ data: m });
      }
      terminate() {}
    }
    vi.stubGlobal("Worker", TheWorker);
    (await import("../wasm/holon_wasm.js")).initSync({ module: WASM });
    const compiler = await import("./compiler");
    const { printLinesLater } = await import("./holonText");
    const { Evaluator: Ev } = await import("../wasm/holon_wasm.js");
    return { compiler, printLinesLater, ev: new Ev() };
  }
  type Doc = { nodes: { id: string; position: { x: number | null; y: number } }[]; edges: { source: string; target: string }[] };
  const ended = (h: { promise: Promise<unknown> }) => h.promise.then(() => null, (e: unknown) => e);

  it("the printer's refusal: kept, had at once when asked again", { timeout: LONG }, async () => {
    const { compiler, printLinesLater, ev } = await withTheWorker();
    const doc = buildSample(samples().find((s) => s.name === "hello-api")!, ev) as unknown as Doc;
    const refused = doc.nodes
      .map((gone) => ({ ...doc, nodes: doc.nodes.filter((n) => n !== gone), edges: doc.edges.filter((e) => e.source !== gone.id && e.target !== gone.id) }))
      .find((d) => {
        try {
          printed(ev, "hello-api", d, {}, undefined, false);
          return false;
        } catch {
          return true;
        }
      })!;
    const why = await ended(printLinesLater("hello-api", refused as never, ev));
    expect(why).toBeInstanceOf(compiler.Refused);
    expect((why as InstanceType<typeof compiler.Refused>).verdict).toBe(true);
    const again = printLinesLater("hello-api", refused as never, ev);
    expect(again.done).toBe(true);
    expect(again.error).toBe(why);
  });

  it("a document the bridge can't read: not kept; the same canvas fixed (one key) is written", { timeout: LONG }, async () => {
    const { compiler, printLinesLater, ev } = await withTheWorker();
    const doc = buildSample(samples().find((s) => s.name === "hello-api")!, ev) as unknown as Doc;
    // A node at a position that is not a number (NaN is written as null): the bridge reads
    // positions strictly, the key leaves them out.
    const unreadable = { ...doc, nodes: doc.nodes.map((n, i) => (i === 0 ? { ...n, position: { x: null, y: 0 } } : n)) };
    const why = await ended(printLinesLater("hello-api", unreadable as never, ev));
    expect(why).toBeInstanceOf(compiler.Refused);
    expect((why as InstanceType<typeof compiler.Refused>).verdict).toBe(false);
    const fixed = printLinesLater("hello-api", doc as never, ev);
    expect(fixed.done).toBe(false);
    expect((await fixed.promise).text).toContain('flow("hello-api"');
  });
});
