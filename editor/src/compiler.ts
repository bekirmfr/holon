// The compiler, asked from the page and run off its thread (a trial; compileWorker.ts).
//
// - One result per text. Every pane that needs a text compiled (the status tab, the canvas, the
//   text pane, Problems) asks here; the same text (with the same layout) is compiled once, and
//   those who ask while it compiles wait on the one compile. `compile_text` (the bridge) answers
//   what `compile_holon`, `kept_canvas` and `holon_mistakes` each compiled the text again for.
// - Latest wins. Whoever asks holds a handle; released while its compile still runs and nobody
//   else waits on it, the worker is ended and started again (a wasm call can't be interrupted,
//   and the newest text would otherwise wait behind a compile nobody wants). Starting a worker
//   again costs loading the wasm again, well under a second; a compile about to end is left to.
// - The person is told. What runs, since when, and how long it is expected to take (compileTimes.ts)
//   is published for the indicator (Compiling.tsx).
//
// Two workers: one for what is long (a compile, a canvas printed, a format, the statement graph),
// one for what a keystroke or the cursor asks (colours, hover, completion), so those never wait
// behind a compile.
//
// Without workers (the tests' jsdom) everything is answered at once on the caller's thread, as
// before, and `done` handles let callers go on in the same tick.

import { estimateHeight, tidyPositions, type TidyNode } from "./canvasTidy";
import { compile_text, holon_complete, holon_format, holon_graph, holon_highlight, holon_hover, holon_usage } from "../wasm/holon_wasm.js";
import type { WorkerAsk, WorkerSaid } from "./compileWorker";
import { predictMs, recordMs } from "./compileTimes";
import type { FlowDocument } from "./server";

/** What one compile of a text says (the bridge's `compile_text`). */
export type Mistake = { from: number; to: number; message: string };
export type CompiledOk = {
  ok: true;
  name: string | null;
  /** The kept canvas (trace, bindings, source, layout) when the text has a unit; else its document. */
  doc: FlowDocument;
  names: Record<string, string>;
  lines: Record<string, number>;
  spans: Record<string, [number, number]>;
  mistakes: Mistake[];
  unit: string | null;
  placed: "as_drawn" | "other_code" | null;
  /** Why the text has no canvas to keep (what `kept_canvas` throws), or null. */
  kept_error: string | null;
};
export type CompiledBad = { ok: false; error: string; mistakes: Mistake[] };
export type Compiled = CompiledOk | CompiledBad;

/** A request dropped because a newer one took its place. */
export class Superseded extends Error {
  constructor() {
    super("superseded by a newer request");
  }
}

/** What was asked: its answer when it comes, or already (`done`: `value`, or with `failed`,
 *  `error`); `release` says the asker no longer wants it. */
export type Handle<T> = { promise: Promise<T>; done: boolean; failed?: boolean; value?: T; error?: unknown; release: () => void };

/** An answer already had. */
export function doneWith<T>(value: T): Handle<T> {
  return { promise: Promise.resolve(value), done: true, value, release: () => undefined };
}

/** A failure already had. */
export function failedWith<T>(error: unknown): Handle<T> {
  const promise = Promise.reject<T>(error);
  promise.catch(() => undefined);
  return { promise, done: true, failed: true, error, release: () => undefined };
}

/** `ok` with the answer, or `bad` with why there is none: in this same tick when it is already
 *  had (so without workers everything goes on as it did), else when it comes. A request dropped
 *  for a newer one calls neither. */
export function when<T>(h: Handle<T>, ok: (v: T) => void, bad?: (e: unknown) => void): void {
  if (h.done) {
    if (!h.failed) ok(h.value as T);
    else if (!(h.error instanceof Superseded)) bad?.(h.error);
    return;
  }
  h.promise.then(ok, (e) => {
    if (!(e instanceof Superseded)) bad?.(e);
  });
}

/** What `f` asks with `h`'s answer, as one handle: already had when both are. */
export function andThen<T, U>(h: Handle<T>, f: (v: T) => Handle<U>): Handle<U> {
  if (h.done) {
    if (h.failed) return failedWith<U>(h.error);
    try {
      return f(h.value as T);
    } catch (e) {
      return failedWith<U>(e);
    }
  }
  let inner: Handle<U> | null = null;
  let released = false;
  const out: Handle<U> = {
    done: false,
    promise: h.promise.then((v) => {
      if (released) throw new Superseded();
      inner = f(v);
      return inner.promise;
    }),
    release: () => {
      released = true;
      h.release();
      inner?.release();
    },
  };
  out.promise.then(
    (v) => {
      out.done = true;
      out.value = v;
    },
    (e) => {
      out.done = true;
      out.failed = true;
      out.error = e;
    },
  );
  return out;
}

type LaneName = "heavy" | "light";
type Job = {
  id: number;
  lane: LaneName;
  ask: WorkerAsk;
  key: string | null;
  label: string;
  flow: string | null;
  size: number;
  /** Lower goes first; equal, first come. */
  priority: number;
  waiters: number;
  promise: Promise<unknown>;
  resolve: (v: unknown) => void;
  reject: (e: unknown) => void;
  startedAt: number | null;
  predictedMs: number;
  settled: boolean;
};
type Lane = { name: LaneName; worker: Worker | null; queue: Job[]; running: Job | null; starts: number };

const WORKERS = typeof Worker !== "undefined";
/** Whether what is asked is answered later, by a worker; else at once, on the caller's thread. */
export const BACKGROUND = WORKERS;
const lanes: Record<LaneName, Lane> = { heavy: { name: "heavy", worker: null, queue: [], running: null, starts: 0 }, light: { name: "light", worker: null, queue: [], running: null, starts: 0 } };
let nextId = 1;
const inflight = new Map<string, Job>();

// ── results kept ────────────────────────────────────────────────────────────────────────────
// By what was asked. Kept while the texts they are of stay under a size in all, the two used
// last always. A large flow's document is tens of megabytes, and each key typed in its text is
// another one: the size is the workroom's text, so of a flow that large two are kept (what is
// shown and what it was), and of small flows hundreds.
const KEEP_CHARS = 1_000_000;
const results = new Map<string, { value: unknown; size: number }>();
function keep(key: string, value: unknown, size: number) {
  results.delete(key);
  results.set(key, { value, size });
  let total = 0;
  for (const r of results.values()) total += r.size;
  for (const k of [...results.keys()]) {
    if (total <= KEEP_CHARS || results.size <= 2) break;
    total -= results.get(k)!.size;
    results.delete(k);
  }
}
function kept(key: string): { value: unknown } | undefined {
  const r = results.get(key);
  if (r) {
    results.delete(key);
    results.set(key, r);
  }
  return r;
}

// ── what the indicator reads ────────────────────────────────────────────────────────────────
export type Running = { id: number; label: string; flow: string | null; op: WorkerAsk["op"]; startedAt: number; predictedMs: number; size: number };
export type CompilerState = { running: Running[]; waiting: number };
let state: CompilerState = { running: [], waiting: 0 };
const listeners = new Set<() => void>();
function publish() {
  const running: Running[] = [];
  let waiting = 0;
  for (const lane of Object.values(lanes)) {
    // What the cursor asks is over before it could be read: only the long lane is told.
    if (lane.name !== "heavy") continue;
    if (lane.running) running.push({ id: lane.running.id, label: lane.running.label, flow: lane.running.flow, op: lane.running.ask.op, startedAt: lane.running.startedAt!, predictedMs: lane.running.predictedMs, size: lane.running.size });
    waiting += lane.queue.length;
  }
  state = { running, waiting };
  for (const l of listeners) l();
}
export const compilerState = () => state;
export function onCompilerState(l: () => void): () => void {
  listeners.add(l);
  return () => listeners.delete(l);
}

/** Every request a worker answered, for measuring (and the tests of "once per text"). */
export type Ran = { op: WorkerAsk["op"]; label: string; size: number; ms: number; waitedMs: number; memory: number | null; ended: "answered" | "failed" | "dropped" };
export const ran: Ran[] = [];
const note = (r: Ran) => {
  ran.push(r);
  if (ran.length > 500) ran.splice(0, ran.length - 500);
};
if (typeof window !== "undefined") (window as unknown as { __holonCompiler?: unknown }).__holonCompiler = { ran, lanes, results, ask: (text: string, flow: string) => requestCompiled(text, null, { flow, label: `compile ${flow}` }), colours: (text: string) => requestColours(text) };

/** Runs `f` in a task of its own, after the page has had a chance to draw and take input. Not
 *  a timer: those are held back in a page that is not in front. Returns how to call it off. */
export function nextTask(f: () => void): () => void {
  if (typeof MessageChannel === "undefined") {
    const t = setTimeout(f, 0);
    return () => clearTimeout(t);
  }
  let on = true;
  const ch = new MessageChannel();
  ch.port1.onmessage = () => {
    ch.port1.close();
    if (on) f();
  };
  ch.port2.postMessage(0);
  return () => {
    on = false;
  };
}

// ── the workers ─────────────────────────────────────────────────────────────────────────────
function workerOf(lane: Lane): Worker {
  if (lane.worker) return lane.worker;
  // The options are written out for Vite, which reads them to bundle the worker.
  const w = new Worker(new URL("./compileWorker.ts", import.meta.url), { type: "module" });
  lane.starts++;
  w.onmessage = (e: MessageEvent<WorkerSaid>) => {
    // Reading the answer copies it onto the page (a large flow's canvas: a few tenths of a
    // second). Who waited for it goes on in a task of its own, so the two are not one block.
    const said = e.data;
    nextTask(() => {
      const job = lane.running;
      if (!job || job.id !== said.id || lane.worker !== w) return;
      lane.running = null;
      const waitedMs = performance.now() - job.startedAt!;
      note({ op: job.ask.op, label: job.label, size: job.size, ms: said.ms, waitedMs, memory: (said.ok ? said.memory : undefined) ?? null, ended: said.ok ? "answered" : "failed" });
      recordMs(job.ask.op, job.size, said.ms, job.flow);
      if (said.ok) settle(job, said.value);
      else fail(job, new Error(said.error));
      // A trap leaves the wasm instance as it fell: the next request gets a new one.
      if (!said.ok && said.fatal) end(lane);
      pump(lane);
    });
  };
  // The worker itself failed (its script, or the wasm, didn't load; it ran out of memory): what
  // it was doing fails saying so, and the next request starts a new one.
  w.onerror = (e) => {
    const job = lane.running;
    lane.running = null;
    end(lane);
    if (job) {
      note({ op: job.ask.op, label: job.label, size: job.size, ms: performance.now() - job.startedAt!, waitedMs: 0, memory: null, ended: "failed" });
      fail(job, new Error(`the compiler stopped: ${e.message || "its worker failed"}`));
    }
    pump(lane);
  };
  lane.worker = w;
  return w;
}
function end(lane: Lane) {
  lane.worker?.terminate();
  lane.worker = null;
}

function settle(job: Job, value: unknown) {
  if (job.settled) return;
  job.settled = true;
  if (job.key !== null) {
    inflight.delete(job.key);
    keep(job.key, value, job.size);
  }
  job.resolve(value);
}
function fail(job: Job, e: unknown) {
  if (job.settled) return;
  job.settled = true;
  if (job.key !== null) inflight.delete(job.key);
  job.reject(e);
}

function pump(lane: Lane) {
  if (!lane.running && lane.queue.length > 0) {
    let first = 0;
    for (let i = 1; i < lane.queue.length; i++) if (lane.queue[i].priority < lane.queue[first].priority) first = i;
    const job = lane.queue.splice(first, 1)[0];
    lane.running = job;
    job.startedAt = performance.now();
    job.predictedMs = predictMs(job.ask.op, job.size, job.flow);
    workerOf(lane).postMessage({ id: job.id, ask: job.ask });
  }
  publish();
}

/** A compile that would end within this is left to end, though nobody waits on it any more. */
const LET_END_MS = 250;

function drop(job: Job) {
  const lane = lanes[job.lane];
  if (job.settled) return;
  if (lane.running === job && lane.name === "light") {
    // What a key asked is over in a moment: it is left to end, and its answer not looked at
    // (ending the worker would load the wasm again at every key).
    fail(job, new Superseded());
    return;
  }
  if (lane.running === job) {
    const left = job.predictedMs - (performance.now() - job.startedAt!);
    if (job.key !== null && left > 0 && left < LET_END_MS) return; // about to end: its result is kept
    lane.running = null;
    note({ op: job.ask.op, label: job.label, size: job.size, ms: performance.now() - job.startedAt!, waitedMs: 0, memory: null, ended: "dropped" });
    end(lane);
  } else {
    const at = lane.queue.indexOf(job);
    if (at >= 0) lane.queue.splice(at, 1);
  }
  fail(job, new Superseded());
  pump(lane);
}

/** `signal`: aborted, the asker no longer wants it (as `release`). */
export type Asked = { label?: string; flow?: string | null; priority?: number; signal?: AbortSignal };

/** Ask a worker; `direct` answers on this thread where there are no workers. */
function asked<T>(lane: LaneName, ask: WorkerAsk, key: string | null, size: number, direct: () => T, opts: Asked = {}): Handle<T> {
  if (key !== null) {
    const r = kept(key);
    if (r) return doneWith(r.value as T);
  }
  if (!WORKERS) {
    // As it was: on this thread, at once. What throws, throws from the promise.
    try {
      const value = direct();
      if (key !== null) keep(key, value, size);
      return doneWith(value);
    } catch (e) {
      return failedWith<T>(e);
    }
  }
  let job = key === null ? undefined : inflight.get(key);
  if (job) {
    job.waiters++;
    if (opts.priority !== undefined && opts.priority < job.priority) job.priority = opts.priority;
  } else {
    let resolve!: (v: unknown) => void;
    let reject!: (e: unknown) => void;
    const promise = new Promise<unknown>((res, rej) => {
      resolve = res;
      reject = rej;
    });
    // One dropped with nobody waiting is not an error anyone must catch.
    promise.catch(() => undefined);
    job = { id: nextId++, lane, ask, key, label: opts.label ?? ask.op, flow: opts.flow ?? null, size, priority: opts.priority ?? 0, waiters: 1, promise, resolve, reject, startedAt: null, predictedMs: 0, settled: false };
    if (key !== null) inflight.set(key, job);
    const l = lanes[lane];
    l.queue.push(job);
    // What is asked for now goes before what is read ahead (an earlier version's canvas): one of
    // those running is put back in line, to start again after.
    const behind = l.running;
    if (behind && job.priority < behind.priority) {
      l.running = null;
      note({ op: behind.ask.op, label: behind.label, size: behind.size, ms: performance.now() - behind.startedAt!, waitedMs: 0, memory: null, ended: "dropped" });
      end(l);
      behind.startedAt = null;
      l.queue.push(behind);
    }
    pump(l);
  }
  const mine = job;
  let released = false;
  const handle: Handle<T> = {
    promise: mine.promise as Promise<T>,
    done: false,
    release: () => {
      if (released) return;
      released = true;
      if (--mine.waiters <= 0) drop(mine);
    },
  };
  mine.promise.then(
    (v) => {
      handle.done = true;
      handle.value = v as T;
    },
    (e) => {
      handle.done = true;
      handle.failed = true;
      handle.error = e;
    },
  );
  return handle;
}

// ── a text compiled ─────────────────────────────────────────────────────────────────────────
const SEP = "\u0000";
const compileKey = (text: string, layout: unknown) => `compile${SEP}${layout == null ? "" : JSON.stringify(layout)}${SEP}${text}`;
/** The layouts each text was compiled with: who asks for a text with any layout takes one. */
const layoutsOf = new Map<string, Set<string>>();

/** `text` compiled (with `layout` on its canvas; `undefined`: with any, where one is kept or
 *  being compiled, else with none). Compiled once: asked again, it is answered from what is kept. */
export function requestCompiled(text: string, layout?: unknown, opts: Asked = {}): Handle<Compiled> {
  let key = compileKey(text, layout ?? null);
  if (layout === undefined) {
    for (const k of layoutsOf.get(text) ?? []) {
      if (results.has(k) || inflight.has(k)) {
        key = k;
        break;
      }
    }
  }
  let known = layoutsOf.get(text);
  if (!known) layoutsOf.set(text, (known = new Set()));
  known.add(key);
  // Texts nothing is kept of or being compiled for are forgotten (each key holds its whole text).
  if (layoutsOf.size > 8) {
    for (const [t, ks] of layoutsOf) if (t !== text && ![...ks].some((k) => results.has(k) || inflight.has(k))) layoutsOf.delete(t);
  }
  const sent = key === compileKey(text, null) ? null : (layout ?? null);
  return asked<Compiled>("heavy", { op: "compile", text, layout: sent }, key, text.length, () => compile_text(text, sent) as Compiled, { label: "compile", ...opts });
}

/** {@link requestCompiled}, for who waits to the end (or until `opts.signal` aborts). */
export function compiled(text: string, layout?: unknown, opts: Asked = {}): Promise<Compiled> {
  const h = requestCompiled(text, layout, opts);
  if (opts.signal && !h.done) {
    if (opts.signal.aborted) h.release();
    else opts.signal.addEventListener("abort", h.release, { once: true });
  }
  return h.promise;
}

/** `text`'s compile if it is kept (or, without workers, compiled now): never starts a worker. */
export function compiledNow(text: string): Compiled | undefined {
  for (const k of layoutsOf.get(text) ?? []) {
    const r = kept(k);
    if (r) return r.value as Compiled;
  }
  if (!WORKERS) return requestCompiled(text).value;
  return undefined;
}

// ── the rest of what is long ────────────────────────────────────────────────────────────────
/** What may wait: a request with this priority lets one asked for now (a compile, a canvas's
 *  facts) go first, also when it is already running (it starts again after). */
const BEHIND = 1;

/** The text's statement graph (holonText.ts's holonGraph), once per text. It reads the whole
 *  flow again (minutes for a very large one, measured in the trial), and only a level of the
 *  canvas waits for it: what a deploy or a save needs goes before it. */
export function requestGraph<G>(text: string, every = false, opts: Asked = {}): Handle<G> {
  return asked<G>("heavy", { op: "graph", text, every }, `graph${SEP}${every ? 1 : 0}${SEP}${text}`, text.length, () => holon_graph(text, every) as G, { label: "statements", priority: BEHIND, ...opts });
}

/** A canvas written as text. `direct` prints it here, where there are no workers. */
export function requestPrinted<P = string>(name: string | null, docOf: () => unknown, names: Record<string, string>, bindings: Record<string, string> | null, direct: () => P, opts: Asked & { lines?: boolean } = {}): Handle<P> {
  if (!WORKERS) return asked<P>("heavy", { op: "print", name, doc: "", names, bindings }, null, 0, direct, opts);
  let json: string;
  try {
    json = JSON.stringify(docOf());
  } catch (e) {
    return failedWith<P>(e);
  }
  return asked<P>("heavy", { op: "print", name, doc: json, names, bindings, lines: opts.lines }, null, json.length, direct, { label: "write the text", ...opts });
}

/** What keeping a canvas sends beside its text (keptFlow.ts's flowToKeep): the code its text
 *  compiles to and where its nodes were moved. The text is compiled for it, so for a large flow
 *  it is as long as a compile. `direct` works it out here, where there are no workers. */
export function requestKept<K>(canvasOf: () => unknown, text: string, direct: () => K, opts: Asked = {}): Handle<K> {
  if (!WORKERS) return asked<K>("heavy", { op: "keep", canvas: "", text }, null, 0, direct, opts);
  let json: string;
  try {
    json = JSON.stringify(canvasOf());
  } catch (e) {
    return failedWith<K>(e);
  }
  return asked<K>("heavy", { op: "keep", canvas: json, text }, null, text.length, direct, { label: "keep the flow", ...opts });
}

/** What a canvas declares (its server, what it would ask for, where its secrets go), worked out
 *  off the page's thread: App.tsx asks for a canvas too large to work out between two frames. */
export function requestFacts<F>(docOf: () => unknown, port: string, args: [string[], string[], string[]], direct: () => F, opts: Asked = {}): Handle<F> {
  if (!WORKERS) return asked<F>("heavy", { op: "facts", doc: "", port, args }, null, 0, direct, opts);
  let json: string;
  try {
    json = JSON.stringify(docOf());
  } catch (e) {
    return failedWith<F>(e);
  }
  return asked<F>("heavy", { op: "facts", doc: json, port, args }, null, json.length, direct, { label: "read the canvas", ...opts });
}

/** Where the tidy layout puts each node (canvasTidy.ts's tidyPositions), worked out off the
 *  page's thread: only sizes and wires are sent, and places come back. On the light lane, so it
 *  does not wait behind a compile. */
export function requestTidied(nodes: TidyNode[], edges: { source: string; target: string }[], opts: Asked = {}): Handle<Map<string, { x: number; y: number }>> {
  if (!WORKERS) return doneWith(tidyPositions(nodes, edges));
  const index = new Map(nodes.map((n, i) => [n.id, i]));
  const heights = Float64Array.from(nodes, (n) => n.measured?.height ?? n.height ?? estimateHeight(n));
  const widths = Float64Array.from(nodes, (n) => n.measured?.width ?? n.width ?? NaN);
  const pairs: number[] = [];
  for (const e of edges) {
    const from = index.get(e.source);
    const to = index.get(e.target);
    if (from !== undefined && to !== undefined) pairs.push(from, to);
  }
  const h = asked<Float64Array>("light", { op: "tidy", heights, widths, wires: Int32Array.from(pairs) }, null, nodes.length, () => new Float64Array(0), { label: "lay out", ...opts });
  return andThen(h, (at) => doneWith(new Map(nodes.map((n, i) => [n.id, { x: at[2 * i], y: at[2 * i + 1] }]))));
}

/** The text as `holon fmt` writes it; rejects with why it can't be. */
export function requestFormatted(text: string, opts: Asked = {}): Handle<string> {
  return asked<string>("heavy", { op: "format", text }, `format${SEP}${text}`, text.length, () => holon_format(text), { label: "format", ...opts });
}

// ── what a key or the cursor asks ───────────────────────────────────────────────────────────
/** The text's colours: three numbers a stretch (from, to, its class's place in `classes`). */
export type Colours = { spans: Uint32Array; classes: string[] };
export function requestColours(text: string): Handle<Colours> {
  return asked<Colours>("light", { op: "colours", text }, null, text.length, () => {
    const classes: string[] = [];
    const found = holon_highlight(text) as { from: number; to: number; class: string }[];
    const spans = new Uint32Array(found.length * 3);
    found.forEach((c, i) => {
      let at = classes.indexOf(c.class);
      if (at < 0) at = classes.push(c.class) - 1;
      spans.set([c.from, c.to, at], i * 3);
    });
    return { spans, classes };
  });
}

export type InspectedSaid = { word: string; hover: string; usage: unknown } | null;
/** The name at the cursor or just before it: its hover and its usage (holonText.ts's inspectAt). */
export function requestInspected(text: string, offset: number): Handle<InspectedSaid> {
  return asked<InspectedSaid>("light", { op: "inspect", text, offset }, null, text.length, () => {
    for (const at of [offset, offset - 1]) {
      if (at < 0) continue;
      const h = holon_hover(text, at) as { from: number; to: number; text: string } | undefined;
      if (h) return { word: text.slice(h.from, h.to), hover: h.text, usage: holon_usage(text, at) ?? null };
    }
    return null;
  });
}

export function requestHover(text: string, offset: number): Handle<{ from: number; to: number; text: string } | null> {
  return asked("light", { op: "hover", text, offset }, null, text.length, () => holon_hover(text, offset) ?? null);
}

export function requestCompletions<C>(text: string, offset: number): Handle<C[]> {
  return asked<C[]>("light", { op: "complete", text, offset }, null, text.length, () => holon_complete(text, offset) as C[]);
}

/** For the tests: forget what is kept. */
export function forgetCompiled() {
  results.clear();
  layoutsOf.clear();
}
