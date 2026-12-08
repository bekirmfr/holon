// The compiler off the page's own thread (compiler.ts): a worker with its own copy of the wasm
// bridge. A compile of a large flow takes seconds to minutes; run here, the page goes on drawing,
// scrolling and taking keys meanwhile. One request at a time, answered in order; the page ends
// the worker to drop a compile that is out of date (a wasm call can't be interrupted).

import { hashesIn, unitsToCarry } from "./carriedUnits";
import { tidyPositions } from "./canvasTidy";
import type { CheckInput, Compiled, CompileInput } from "./compiler";
import { buildOf } from "./wasmBuild";
import init, {
  Evaluator,
  build_preimage,
  check_text,
  compile_checked,
  compile_steps,
  holon_complete,
  holon_format,
  holon_graph,
  kept_layout_from,
  holon_highlight_classes,
  holon_highlight_flat,
  holon_hover,
  holon_usage,
  make_room,
} from "../wasm/holon_wasm.js";

export type WorkerAsk =
  | { op: "compile"; input: CompileInput }
  | { op: "check"; input: CheckInput }
  | { op: "whole"; input: CompileInput }
  | { op: "graph"; text: string; every: boolean }
  | { op: "print"; name: string | null; doc: string; names: Record<string, string>; bindings: Record<string, string> | null; lines?: boolean }
  | { op: "keep"; canvas: string; input: CompileInput }
  | { op: "facts"; doc: string; port: string; args: [string[], string[], string[]] }
  | { op: "tidy"; heights: Float64Array; widths: Float64Array; wires: Int32Array }
  | { op: "format"; text: string }
  | { op: "colours"; text: string }
  | { op: "inspect"; text: string; offset: number }
  | { op: "hover"; text: string; offset: number }
  | { op: "complete"; text: string; offset: number };

/** `fatal`: the wasm trapped, or (`load`) never loaded: this worker answers nothing more.
 *  `build`: which compiler answered (wasmBuild.ts, of the wasm this worker runs). */
export type WorkerSaid = { id: number; ok: true; value: unknown; ms: number; build?: string } | { id: number; ok: false; error: string; ms: number; fatal?: boolean; load?: boolean; build?: string; verdict?: boolean };

// The wasm is read here, not by the bridge's own loader, so that the bytes run are the bytes named.
let build: string | undefined;
const ready = (async () => {
  const bytes = new Uint8Array(await (await fetch(new URL("../wasm/holon_wasm_bg.wasm", import.meta.url))).arrayBuffer());
  build = buildOf(bytes);
  return init({ module_or_path: bytes });
})();

// Room for a large text's compile, made in one piece before it (the bridge's make_room says why:
// memory grown a little at a time was most of a fresh worker's first compile). What a compile and
// its check came to hold on the workroom copy: 580 MB for 901,431 characters, so about 650 bytes
// a character; a text under LARGE_TEXT grows little and is left to. Nothing is held that the
// compile would not have come to hold itself.
const LARGE_TEXT = 100_000;
const ROOM_PER_CHAR = 650;
const MOST_ROOM = 1_500_000_000;
async function roomFor(text: string): Promise<void> {
  if (text.length < LARGE_TEXT) return;
  const have = (await ready).memory.buffer.byteLength;
  const more = Math.min(text.length * ROOM_PER_CHAR, MOST_ROOM) - have;
  if (more > 0) make_room(more);
}

/** The last text compiled with no layout, and its steps: what a save or a deploy of that text
 *  reads its layout beside, without lowering the text again. One, so one flow's document. */
let last: { text: string; said: Compiled } | null = null;
function steps(input: CompileInput): Compiled {
  if (input.layout === null && last?.text === input.text) return last.said;
  const said = compile_steps(input) as Compiled;
  if (input.layout === null) last = { text: input.text, said };
  return said;
}
let classes: string[] | null = null;

const fromHex = (hex: string) => Uint8Array.from(hex.match(/.{2}/g) ?? [], (b) => parseInt(b, 16));

/** An evaluator of one request's own, holding the units and modules its canvas carries (`had`:
 *  their hashes, which the page that sent them holds). */
function withCarried<T>(doc: { units?: string[]; modules?: { engine: string; params: unknown }[] }, f: (ev: Evaluator, had: Set<string>) => T): T {
  const ev = new Evaluator();
  const had = new Set<string>();
  try {
    for (const hex of doc.units ?? []) {
      try {
        had.add(ev.insert(fromHex(hex)));
      } catch {
        // As on the page (docUnits.ts): the rest are restored regardless.
      }
    }
    for (const m of doc.modules ?? []) {
      try {
        had.add(ev.insert_module(m.engine, m.params));
      } catch {
        // The same.
      }
    }
    return f(ev, had);
  } finally {
    ev.free();
  }
}

const tried = <T,>(f: () => T, otherwise: T): T => {
  try {
    return f();
  } catch {
    return otherwise;
  }
};

function answer(ask: WorkerAsk): { value: unknown; transfer?: Transferable[] } {
  switch (ask.op) {
    case "compile":
      return { value: steps(ask.input) };
    case "check":
      return { value: check_text(ask.input) };
    case "whole": {
      // The steps and the check in one pass: a text taken is also what a save of it reads.
      const said = compile_checked(ask.input) as Compiled;
      if (said.ok && ask.input.layout === null) last = { text: ask.input.text, said };
      return { value: said };
    }
    case "graph":
      return { value: holon_graph(ask.text, ask.every) };
    case "print": {
      // A canvas printed needs its holons' units: put into an evaluator of this request's own.
      const doc = JSON.parse(ask.doc) as { units?: string[]; modules?: { engine: string; params: unknown }[] };
      const ev = new Evaluator();
      try {
        for (const hex of doc.units ?? []) {
          try {
            ev.insert(fromHex(hex));
          } catch {
            // As on the page (docUnits.ts): the rest are restored regardless.
          }
        }
        for (const m of doc.modules ?? []) {
          try {
            ev.insert_module(m.engine, m.params);
          } catch {
            // The same.
          }
        }
        try {
          if (ask.lines) return { value: ev.print_holon_lines(ask.name ?? undefined, doc, ask.names, ask.bindings ?? undefined) };
          return { value: ev.print_holon(ask.name ?? undefined, doc, ask.names, ask.bindings ?? undefined) };
        } catch (e) {
          // The printer's refusal of this canvas: an Error the bridge makes of its words (a
          // JsError), the same each time this build is given this canvas, so the page may keep
          // it (compiler.ts). Anything else thrown (a trap, a RangeError, the document not read)
          // is not a verdict on the canvas.
          if (e instanceof Error && e.constructor === Error) throw Object.assign(e, { verdict: true });
          throw e;
        }
      } finally {
        ev.free();
      }
    }
    case "keep": {
      // As holon-author's `layout_of`, from the text's steps (its last compile here, or lowered
      // now), not from a compile of its own.
      const c = steps(ask.input);
      if (!c.ok) throw new Error(c.error);
      if (c.kept_error !== null || c.unit === null) throw new Error(c.kept_error ?? "the text has no unit");
      return { value: kept_layout_from(JSON.parse(ask.canvas), c.unit, c.doc) };
    }
    case "facts": {
      // What App.tsx works out of a canvas when its structure changes, each as it does there.
      const doc = JSON.parse(ask.doc) as { nodes: unknown[]; edges: unknown[]; units?: string[]; modules?: { engine: string; params: unknown }[] };
      const value = withCarried(doc, (ev, had) => {
        const derived = ev.derive_server(doc.nodes, doc.edges, ask.port, ...ask.args);
        const hash = tried(() => ev.flow_unit(doc.nodes, doc.edges, ask.port, ...ask.args) as string, null);
        return {
          derived,
          caps: doc.nodes.length === 0 || hash === null ? null : tried(() => (ev.deployed_capability_names(hash) as string[]).sort(), null),
          sent: doc.nodes.length === 0 || hash === null ? undefined : tried(() => ev.sent_secrets(hash) as Record<string, string[]>, undefined),
          marks: doc.nodes.length === 0 ? {} : tried(() => (ev.secret_marks(doc.nodes, doc.edges, ask.port, ...ask.args) ?? {}) as Record<string, string[]>, {}),
          // The units made here that the page reads by these hashes (a deploy, a replay, a
          // request tried): sent with the facts, so the page does not make them again
          // (carriedUnits.ts). Only what the page did not send: it holds the rest.
          built: unitsToCarry([...(hash === null ? [] : [hash]), ...hashesIn(derived)], had, { getUnit: (h) => ev.get_unit(h), moduleEntry: (h) => ev.module_entry(h), preimage: (u) => build_preimage(u) }),
        };
      });
      // Handed over, not copied.
      return { value, transfer: [value.built.bytes.buffer] };
    }
    case "tidy": {
      // The canvas's tidy (canvasTidy.ts), of sizes and wires alone: node i is `heights[i]` tall
      // and `widths[i]` wide (NaN: the layout's width), wire k goes from `wires[2k]` to `wires[2k+1]`.
      const nodes = Array.from(ask.heights, (height, i) => ({ id: String(i), position: { x: 0, y: 0 }, height, width: Number.isNaN(ask.widths[i]) ? undefined : ask.widths[i] }));
      const edges: { source: string; target: string }[] = [];
      for (let k = 0; k + 1 < ask.wires.length; k += 2) edges.push({ source: String(ask.wires[k]), target: String(ask.wires[k + 1]) });
      const at = tidyPositions(nodes, edges);
      const out = new Float64Array(nodes.length * 2);
      nodes.forEach((n, i) => {
        const p = at.get(n.id)!;
        out[2 * i] = p.x;
        out[2 * i + 1] = p.y;
      });
      return { value: out, transfer: [out.buffer] };
    }
    case "format":
      return { value: holon_format(ask.text) };
    case "colours": {
      classes ??= holon_highlight_classes();
      const spans = holon_highlight_flat(ask.text);
      return { value: { spans, classes }, transfer: [spans.buffer] };
    }
    case "inspect": {
      // The name at the cursor, or just before it (holonText.ts's inspectAt).
      for (const at of [ask.offset, ask.offset - 1]) {
        if (at < 0) continue;
        const h = holon_hover(ask.text, at) as { from: number; to: number; text: string } | undefined;
        if (h) return { value: { word: ask.text.slice(h.from, h.to), hover: h.text, usage: holon_usage(ask.text, at) ?? null } };
      }
      return { value: null };
    }
    case "hover":
      return { value: holon_hover(ask.text, ask.offset) ?? null };
    case "complete":
      return { value: holon_complete(ask.text, ask.offset) };
  }
}

const scope = self as unknown as { postMessage: (m: unknown, transfer?: Transferable[]) => void; onmessage: ((e: MessageEvent<{ id: number; ask: WorkerAsk }>) => void) | null };

scope.onmessage = async (e) => {
  const { id, ask } = e.data;
  let from = performance.now();
  try {
    // Loading the wasm is not part of what the request took.
    await ready;
  } catch (err) {
    // The wasm did not load (its file is gone after an upgrade, the network): said as that, so
    // the page does not take it for an answer about the text.
    scope.postMessage({ id, ok: false, error: err instanceof Error ? err.message : String(err), ms: 0, fatal: true, load: true } satisfies WorkerSaid);
    return;
  }
  try {
    from = performance.now();
    if (ask.op === "compile" || ask.op === "check" || ask.op === "whole" || ask.op === "keep") await roomFor(ask.input.text);
    else if (ask.op === "graph") await roomFor(ask.text);
    const { value, transfer } = answer(ask);
    scope.postMessage({ id, ok: true, value, ms: performance.now() - from, build } satisfies WorkerSaid, transfer);
  } catch (err) {
    // A trap (out of memory, a panic) leaves the instance as it fell: the page starts another.
    const fatal = err instanceof WebAssembly.RuntimeError;
    const verdict = !fatal && (err as { verdict?: unknown } | null)?.verdict === true;
    scope.postMessage({ id, ok: false, error: err instanceof Error ? err.message : String(err), ms: performance.now() - from, fatal, build, ...(verdict ? { verdict } : {}) } satisfies WorkerSaid);
  }
};
