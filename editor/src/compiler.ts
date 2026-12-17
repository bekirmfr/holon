// The compiler, asked from the page and run off its thread (compileWorker.ts).
//
// - One result per text. Every pane that needs a text compiled (the status tab, the canvas, the
//   text pane, Problems, a save, a deploy) asks here; the same text (with the same layout) is
//   compiled once, and those who ask while it compiles wait on the one compile.
// - Kept by everything it reads. A compile takes one value, its input ({text, layout, the
//   compiler's version}: `CompileInput`), and is kept under that whole value written out
//   (`keyOf`): there is no input a key could leave out, and no two inputs with one key. In the
//   page's memory only, two results a flow at most.
// - Steps, and the check. Whether a text is taken (its steps written back as the same text:
//   `check_text`, most of a compile's time) is worked out once per text, in the worker, and kept
//   the same way, under the text and the compiler's version: a verdict answers for that text and
//   no other. What must not go on with a text not checked waits for it (`requestChecked`): a
//   canvas that can be edited, a text's mistakes shown, a save, a deploy; nothing is kept or
//   deployed of a text not checked. Where nothing is had of a text, its steps and its verdict
//   come from one pass over it (`compile_checked`).
// - Steps alone, where they can only be read. A canvas that can't be edited and is held to the
//   code the server runs (a deployed version's) is drawn from the steps as soon as they are
//   lowered (`requestCompiled`, `compile_steps`), and the text is checked after, unasked, so the
//   verdict is there when the person goes on to edit it.
// - Latest wins. Whoever asks holds a handle; released while its compile still runs and nobody
//   else waits on it, the worker is ended and started again (a wasm call can't be interrupted,
//   and the newest text would otherwise wait behind a compile nobody wants). Starting a worker
//   again costs loading the wasm again, well under a second; a compile about to end is left to.
// - The person is told. What runs, since when, and how long it is expected to take (compileTimes.ts)
//   is published for the indicator (Compiling.tsx).
//
// - What fails in the compiler is told apart from what it says of a text. A text refused is an
//   answer (`ok: false`). A worker that did not load, stopped, or gave no answer in time fails
//   the request with `CompilerFailed`: whoever waited lets go (a lock, a "still working") and
//   says so, never that the text is at fault or that it has no mistakes.
// - Nothing is held when idle. The long lane's worker (hundreds of megabytes after a large
//   flow) is ended once nothing was asked of it for a while; the next request starts one.
//
// Two workers: one for what is long (a compile, a canvas printed, a format, the statement graph),
// one for what a keystroke or the cursor asks (colours, hover, completion), so those never wait
// behind a compile.
//
// Without workers (the tests' jsdom) everything is answered at once on the caller's thread, as
// before, and `done` handles let callers go on in the same tick.

import { estimateHeight, tidyPositions, type TidyNode } from "./canvasTidy";
import { isVerdict } from "./printed";
import { check_text, compile_checked, compile_steps, compiler_version, holon_complete, holon_format, holon_graph, holon_highlight, holon_hover, holon_usage } from "../wasm/holon_wasm.js";
import type { WorkerAsk, WorkerSaid } from "./compileWorker";
import { predictMs, recordMs } from "./compileTimes";
import { WORDS } from "./compilingWords";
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

/** Everything a compile reads (the bridge's `compile_steps` takes this and nothing else, and
 *  refuses a field it doesn't know or one missing). */
export type CompileInput = { text: string; layout: unknown; version: string };
/** Everything the write-back check reads (it reads no layout). */
export type CheckInput = { text: string; version: string };
/** Whether a text is taken (the bridge's `check_text`): refused, it says what a compile said. */
export type Verdict = { ok: true } | CompiledBad;

/** The compiler itself failed, whatever was asked of it: its worker did not load, stopped, or
 *  gave no answer in time. Nothing is said by it of the text or the canvas asked about. */
export class CompilerFailed extends Error {}
/** The sentence for a compiler that stopped on `e`: its own (a whole sentence), else `e`'s words
 *  made one. */
export const stoppedSaid = (e: unknown): string => (e instanceof CompilerFailed ? e.message : WORDS.stopped(e instanceof Error ? e.message : String(e)));

/** The compiler's own answer that what was asked can't be done (a canvas that can't be written
 *  as text, a text that can't be formatted): said by the compiler that ran, of what it was given.
 *  Not an error raised on the page while a request was being prepared (a unit the page no longer
 *  holds): that is the editor failing, and stays a plain error. Who must tell the two apart
 *  (useTextPane.ts: only a refusal empties the pane) asks for this class, not for an error's words. */
export class Refused extends Error {
  /** `verdict`: the printer's (or compiler's) own refusal of what it was given, the same every
   *  time it is given it; not something else thrown on the way (compileWorker.ts says which). */
  constructor(
    message: string,
    readonly verdict = false,
  ) {
    super(message);
  }
}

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

/** `h`'s answer read through `f`: the same request (released as `h` is), another shape. */
export function mapped<T, U>(h: Handle<T>, f: (v: T) => U): Handle<U> {
  if (h.done) return h.failed ? failedWith<U>(h.error) : doneWith(f(h.value as T));
  const out: Handle<U> = { promise: h.promise.then(f), done: false, release: h.release };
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

/** `ok` with the answer, or `bad` with why there is none: in this same tick when it is already
 *  had (so without workers everything goes on as it did), else when it comes. A request dropped
 *  for a newer one calls neither of those, but `gone`: for who would otherwise wait for ever on
 *  it (the caller's own release ends that way too: `gone` checks it is still the one waited on). */
export function when<T>(h: Handle<T>, ok: (v: T) => void, bad?: (e: unknown) => void, gone?: () => void): void {
  if (h.done) {
    if (!h.failed) ok(h.value as T);
    else if (h.error instanceof Superseded) gone?.();
    else bad?.(h.error);
    return;
  }
  h.promise.then(ok, (e) => {
    if (e instanceof Superseded) gone?.();
    else bad?.(e);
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
  /** How long it is expected to take; null when nothing seen says (compileTimes.ts). */
  predictedMs: number | null;
  settled: boolean;
  /** Where its answer is kept, when not under its own key. */
  keepAs?: (value: unknown) => void;
  /** When it was asked, and by whom (each asker's `by`, in the order they asked): for the page's
   *  own record of long work ({@link WORK}). */
  askedAt: number;
  by: string[];
};
type Lane = { name: LaneName; worker: Worker | null; queue: Job[]; running: Job | null; starts: number; watch: ReturnType<typeof setTimeout> | null; idle: ReturnType<typeof setTimeout> | null };

/** How long things are left: changed by the tests only.
 *  `idleEndMs`: the long lane's worker is ended when nothing was asked of it for this long. It
 *  holds what its largest compile grew it to (580 MB after the workroom copy, measured) and wasm
 *  memory is never given back; starting one again is loading the wasm, well under a second.
 *  `hangMinMs`, `hangTimes`: a request with no answer after the longer of `hangMinMs` and
 *  `hangTimes` times what it was expected to take is given up (its worker ended), so nothing
 *  waits on it for ever. Long on purpose: the slowest honest request seen (a very large flow's
 *  statement graph) took minutes, and is expected to. `hangMaxMs`: the most a first try is
 *  given, whatever it was expected to take. Given up, the same request is given twice as long. */
export const LIMITS = { idleEndMs: 60_000, hangMinMs: 180_000, hangTimes: 10, hangMaxMs: 1_800_000 };
const later = (f: () => void, ms: number) => {
  const t = setTimeout(f, ms);
  // Not what keeps a process (a test's) alive.
  (t as { unref?: () => void }).unref?.();
  return t;
};

const WORKERS = typeof Worker !== "undefined";
/** Whether what is asked is answered later, by a worker; else at once, on the caller's thread. */
export const BACKGROUND = WORKERS;
const lanes: Record<LaneName, Lane> = { heavy: { name: "heavy", worker: null, queue: [], running: null, starts: 0, watch: null, idle: null }, light: { name: "light", worker: null, queue: [], running: null, starts: 0, watch: null, idle: null } };
let nextId = 1;
const inflight = new Map<string, Job>();

// ── results kept ────────────────────────────────────────────────────────────────────────────
// By what was asked. Kept while the texts they are of stay under a size in all, the two used
// last always. A large flow's document is tens of megabytes, and each key typed in its text is
// another one: the size is the workroom's text, so of a flow that large two are kept (what is
// shown and what it was), and of small flows hundreds.
const KEEP_CHARS = 1_000_000;
/** Compiles kept of one flow: what is shown and what it was. */
const KEEP_PER_FLOW = 2;
/** Verdicts kept: each is a few words, under its whole text. */
const KEEP_VERDICTS = 4;
type Result = { value: unknown; size: number; op: WorkerAsk["op"]; flow: string | null; text: string | null };
const results = new Map<string, Result>();
function forget(key: string) {
  const r = results.get(key);
  if (!r) return;
  results.delete(key);
  // A text no compile is kept of any more is not checked for nobody.
  if (r.op === "compile" && r.text !== null && ![...results.values()].some((o) => o.op === "compile" && o.text === r.text)) {
    checking.get(r.text)?.release();
    checking.delete(r.text);
  }
}
function keep(key: string, value: unknown, size: number, of: { op: WorkerAsk["op"]; flow: string | null; text: string | null }) {
  results.delete(key);
  results.set(key, { value, size, ...of });
  const same = (op: string, flow?: string | null) => [...results].filter(([, r]) => r.op === op && (flow === undefined || r.flow === flow)).map(([k]) => k);
  if (of.op === "compile" && of.flow !== null) for (const k of same("compile", of.flow).slice(0, -KEEP_PER_FLOW)) forget(k);
  if (of.op === "check") for (const k of same("check").slice(0, -KEEP_VERDICTS)) forget(k);
  let total = 0;
  for (const r of results.values()) if (r.op !== "check") total += r.size;
  for (const [k, r] of [...results]) {
    if (total <= KEEP_CHARS || results.size <= 2) break;
    if (r.op === "check") continue;
    total -= r.size;
    forget(k);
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
export type Running = { id: number; label: string; flow: string | null; op: WorkerAsk["op"]; startedAt: number; predictedMs: number | null; size: number };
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
      unwatch(lane);
      if (said.ok) recordMs(job.ask.op, job.size, said.ms, job.flow);
      answeredBy(said.build);
      if (said.ok) settle(job, said.value);
      // A text refused is an answer. What throws from a compile or a check, a trap, a wasm that
      // did not load: the compiler failed. What throws elsewhere (a canvas that can't be written
      // as text, a text that can't be formatted) is said of what was asked.
      else if (said.load) fail(job, new CompilerFailed(WORDS.notLoaded(said.error)));
      // The wasm loaded is another version's (the bridge's `this_compiler`): only a reload mends it.
      else if (OTHER_VERSION.test(said.error)) fail(job, new CompilerFailed(WORDS.otherVersion));
      else if (said.fatal || job.ask.op === "compile" || job.ask.op === "check" || job.ask.op === "whole") fail(job, new CompilerFailed(WORDS.stopped(said.error)));
      else fail(job, new Refused(said.error, said.verdict === true));
      // A trap leaves the wasm instance as it fell: the next request gets a new one.
      if (!said.ok && said.fatal) end(lane);
      pump(lane);
    });
  };
  // The worker itself failed (its script, or the wasm, didn't load; it ran out of memory): what
  // it was doing fails saying so, and the next request starts a new one.
  w.onerror = (e) => {
    // A worker ended already (its job dropped, given up) says nothing of the one that followed.
    if (lane.worker !== w) return;
    const job = lane.running;
    lane.running = null;
    unwatch(lane);
    end(lane);
    if (job) {
      fail(job, new CompilerFailed(WORDS.workerFailed((e as { message?: string } | null)?.message || "no reason given")));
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
function unwatch(lane: Lane) {
  if (lane.watch) clearTimeout(lane.watch);
  lane.watch = null;
}
/** `job` got no answer in time: its worker is ended and it fails, saying so. */
function gaveUp(lane: Lane, job: Job) {
  lane.watch = null;
  if (lane.running !== job) return;
  lane.running = null;
  end(lane);
  // The same request asked again is given twice as long: it is not met by the same limit blindly.
  const k = patienceKey(job);
  const times = (patience.get(k) ?? 1) * 2;
  patience.delete(k);
  patience.set(k, times);
  if (patience.size > 16) patience.delete(patience.keys().next().value!);
  fail(job, new CompilerFailed(WORDS.tookTooLong));
  pump(lane);
}
/** How many times the usual limit a request is given: doubled each time it was given up. */
const patience = new Map<string, number>();
const patienceKey = (job: Job) => `${job.ask.op} ${job.size}`;
/** What the bridge's `this_compiler` throws for a request made for another compiler version. */
const OTHER_VERSION = /^asked of compiler /;

/** The compiler build whose answers are kept (wasmBuild.ts). */
let keptOf: string | null = null;
/** An answer came from `build`. One from another build than what is kept is of: nothing kept is
 *  this compiler's, so all of it is forgotten before the answer is kept. Why: a worker is started
 *  again at every compile dropped, and loads the wasm served then; under one version number that
 *  can be another compiler (a rebuild, a server upgraded under the open page), whose steps and
 *  verdicts are not the ones kept. */
function answeredBy(build: string | undefined) {
  if (build === undefined || build === keptOf) return;
  if (keptOf !== null) {
    results.clear();
    layoutsOf.clear();
    writings.clear();
  }
  keptOf = build;
}

/** The page's own record of every request to a worker, one entry as it ends, read with
 *  `performance.getEntriesByName("holon:work")`: what was asked (`op`), by whom (`by`, one name
 *  per asker that shared it), how long it waited in line and ran, and how it ended. Seen by
 *  nobody on the page; what tells one writing of a canvas from three (the owner's "show it
 *  running before designing", 2026-12-07). */
export const WORK = "holon:work";
function noted(job: Job, ended: "answered" | "refused" | "failed" | "let go") {
  const now = performance.now();
  try {
    performance.measure(WORK, { start: job.askedAt, end: now, detail: { op: job.ask.op, flow: job.flow, by: job.by, size: job.size, waitedMs: Math.round((job.startedAt ?? now) - job.askedAt), ranMs: job.startedAt === null ? 0 : Math.round(now - job.startedAt), ended } });
  } catch {
    // No such record here (an old jsdom): nothing is lost but the record.
  }
}

function settle(job: Job, value: unknown) {
  if (job.settled) return;
  job.settled = true;
  noted(job, "answered");
  if (job.key !== null) {
    inflight.delete(job.key);
    if (job.keepAs) job.keepAs(value);
    else keep(job.key, value, job.size, { op: job.ask.op, flow: job.flow, text: textOf(job.ask) });
  }
  job.resolve(value);
  // A text whose steps were just answered is checked next, once, whoever asks or nobody.
  if (job.ask.op === "compile" && (value as Compiled).ok) checkAfter(job.ask.input.text, job.flow);
}
function fail(job: Job, e: unknown) {
  if (job.settled) return;
  job.settled = true;
  noted(job, e instanceof Superseded ? "let go" : e instanceof Refused ? "refused" : "failed");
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
    unwatch(lane);
    // Never past `hangMaxMs` at the first try, whatever is predicted; with no prediction, the
    // floor.
    lane.watch = later(() => gaveUp(lane, job), Math.min(LIMITS.hangMaxMs, Math.max(LIMITS.hangMinMs, LIMITS.hangTimes * (job.predictedMs ?? 0))) * (patience.get(patienceKey(job)) ?? 1));
  }
  // The long lane's worker is not kept for nobody.
  if (lane.idle) clearTimeout(lane.idle);
  lane.idle = null;
  if (lane.name === "heavy" && lane.worker && !lane.running && lane.queue.length === 0) {
    lane.idle = later(() => {
      lane.idle = null;
      if (!lane.running && lane.queue.length === 0) end(lane);
    }, LIMITS.idleEndMs);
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
    const left = job.predictedMs === null ? null : job.predictedMs - (performance.now() - job.startedAt!);
    // About to end: its result is kept. Not a writing: nobody waits on it, and none is finished
    // for a tab that was left.
    if (job.key !== null && job.ask.op !== "print" && left !== null && left > 0 && left < LET_END_MS) return;
    lane.running = null;
    unwatch(lane);
    end(lane);
  } else {
    const at = lane.queue.indexOf(job);
    if (at >= 0) lane.queue.splice(at, 1);
  }
  fail(job, new Superseded());
  pump(lane);
}

/** `signal`: aborted, the asker no longer wants it (as `release`).
 *  `apart` (of {@link requestChecked}): the text's steps are worked out first and alone, then its
 *  check, never the two in one pass. For a text being typed, whose steps are drawn as soon as they
 *  are there (useTextPane.ts): one pass would hold the drawing until the check has ended. */
export type Asked = { label?: string; flow?: string | null; priority?: number; signal?: AbortSignal; apart?: boolean; /** Who asks, for the page's record ({@link WORK}); shown nowhere. */ by?: string };

/** Ask a worker; `direct` answers on this thread where there are no workers. */
function asked<T>(lane: LaneName, ask: WorkerAsk, key: string | null, size: number, direct: () => T, opts: Asked = {}, keepAs?: (value: unknown) => void): Handle<T> {
  if (key !== null) {
    const r = kept(key);
    if (r) return doneWith(r.value as T);
  }
  if (!WORKERS) {
    // As it was: on this thread, at once. What throws, throws from the promise: the compiler's
    // own word on what it was given, as the worker's is.
    try {
      const value = direct();
      if (key !== null && keepAs) keepAs(value);
      else if (key !== null) keep(key, value, size, { op: ask.op, flow: opts.flow ?? null, text: textOf(ask) });
      return doneWith(value);
    } catch (e) {
      // A refusal said here, as the worker's would be: kept only when it is the printer's
      // verdict (printed.ts marks it), as compileWorker.ts says it.
      return failedWith<T>(e instanceof Error && e.constructor === Error ? new Refused(e.message, isVerdict(e)) : e);
    }
  }
  let job = key === null ? undefined : inflight.get(key);
  if (job) {
    job.waiters++;
    job.by.push(opts.by ?? "?");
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
    job = { id: nextId++, lane, ask, key, label: opts.label ?? ask.op, flow: opts.flow ?? null, size, priority: opts.priority ?? 0, waiters: 1, promise, resolve, reject, startedAt: null, predictedMs: null, settled: false, keepAs, askedAt: performance.now(), by: [opts.by ?? "?"] };
    if (key !== null) inflight.set(key, job);
    const l = lanes[lane];
    l.queue.push(job);
    // What is asked for now goes before what is read ahead (an earlier version's canvas): one of
    // those running is put back in line, to start again after.
    // A check running gives way to a compile only: anything else asked is short, and waits.
    // A canvas being written as text is never put back: it goes first only among what waits.
    const behind = l.running;
    if (behind && behind.ask.op !== "print" && job.priority < behind.priority && (behind.ask.op !== "check" || ask.op === "compile" || ask.op === "whole")) {
      l.running = null;
      unwatch(l);
      end(l);
      behind.startedAt = null;
      l.queue.push(behind);
    }
    // A writing asked of an idle worker starts two tasks later, not now: what the same change of
    // the canvas asks a task after it (the canvas's facts, App.tsx) is in line by then, and goes
    // first. Started at once, the writing held the facts back for as long as it ran (most of a
    // minute on a very large flow, seen 2026-12-07), and nothing interrupts a writing.
    if (ask.op === "print" && !l.running) {
      publish();
      nextTask(() => nextTask(() => pump(l)));
    } else pump(l);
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
let version: string | null = null;
/** The one value a compile of `text` with `layout` reads. */
export const inputOf = (text: string, layout: unknown): CompileInput => ({ text, layout: layout ?? null, version: (version ??= compiler_version()) });
/** `value` written out, the same however its fields were put in. */
const written = (value: unknown): string => JSON.stringify(value, (_k, v: unknown) => (v !== null && typeof v === "object" && !Array.isArray(v) ? Object.fromEntries(Object.keys(v).sort().map((k) => [k, (v as Record<string, unknown>)[k]])) : v));
/** What a result is kept under: the whole of what was read to make it, written out. Not a
 *  digest of it: two inputs can't share a key, and the cost is the text held once more. */
export const keyOf = (op: "compile" | "check", input: CompileInput | CheckInput): string => `${op}${SEP}${written(input)}`;
// A request asks for its text's keys several times over (the compile's, the check's, the one
// pass's): each is the whole text written out, so the last few are held by their text, for the
// common case (no layout). Why: 4 to 5 writings of a 900,000-character text per request.
const KEYS_HELD = 4;
const keysHeld = { compile: new Map<string, string>(), check: new Map<string, string>() };
function heldKey(op: "compile" | "check", text: string, make: () => string): string {
  const held = keysHeld[op];
  let key = held.get(text);
  if (key === undefined) {
    key = make();
    held.set(text, key);
    if (held.size > KEYS_HELD) held.delete(held.keys().next().value!);
  }
  return key;
}
const compileKey = (text: string, layout: unknown) => (layout === null || layout === undefined ? heldKey("compile", text, () => keyOf("compile", inputOf(text, null))) : keyOf("compile", inputOf(text, layout)));
const checkKey = (text: string) => heldKey("check", text, () => keyOf("check", checkInputOf(text)));
const textOf = (ask: WorkerAsk): string | null => (ask.op === "compile" || ask.op === "check" || ask.op === "whole" ? ask.input.text : null);
/** The one value a check of `text` reads. */
const checkInputOf = (text: string): CheckInput => ({ text, version: inputOf(text, null).version });
/** The layouts each text was compiled with: who asks for a text with any layout takes one. */
const layoutsOf = new Map<string, Set<string>>();

/** `text` compiled (with `layout` on its canvas; `undefined`: with any, where one is kept or
 *  being compiled, else with none). Compiled once: asked again, it is answered from what is kept. */
export function requestCompiled(text: string, layout?: unknown, opts: Asked = {}): Handle<Compiled> {
  const { key, input } = keyFor(text, layout);
  const lowered = () => asked<Compiled>("heavy", { op: "compile", input }, key, text.length, () => compile_steps(input) as Compiled, { label: "compile", ...opts });
  // Being compiled and checked in one pass: its steps are that pass's, when it takes the text.
  if (!results.has(key) && !inflight.has(key) && inflight.has(wholeKey(key))) return andThen(whole(key, input, opts), (c) => (c.ok ? doneWith(c) : layout === undefined ? requestCompiled(text, null, opts) : lowered()));
  return lowered();
}

/** The key and the input of `text` compiled with `layout` (`undefined`: with any kept or being
 *  compiled, else with none). */
function keyFor(text: string, layout: unknown): { key: string; input: CompileInput } {
  let key = compileKey(text, layout ?? null);
  if (layout === undefined) {
    for (const k of layoutsOf.get(text) ?? []) {
      if (onTheWay(k)) {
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
    for (const [t, ks] of layoutsOf) if (t !== text && !ks.has(key) && ![...ks].some(onTheWay)) layoutsOf.delete(t);
  }
  return { key, input: inputOf(text, key === compileKey(text, null) ? null : layout) };
}

// ── a text compiled and checked in one pass ─────────────────────────────────────────────────
/** What the one pass that makes the compile kept under `key` is asked under. */
const wholeKey = (key: string) => `whole${key.slice("compile".length)}`;
/** Whether the compile kept under `key` is had or being made (alone, or in one pass). */
const onTheWay = (key: string) => results.has(key) || inflight.has(key) || inflight.has(wholeKey(key));
/** `input`'s steps and its verdict from one pass over the text (the bridge's `compile_checked`),
 *  each kept where it would be had it been asked for alone: the steps under the compile's key
 *  when the text is taken, the verdict under the check's. Of a text refused, no steps are kept. */
function whole(key: string, input: CompileInput, opts: Asked): Handle<Compiled> {
  const of = { flow: opts.flow ?? null, text: input.text };
  const size = input.text.length;
  return asked<Compiled>("heavy", { op: "whole", input }, wholeKey(key), size, () => compile_checked(input) as Compiled, { label: "compile", ...opts }, (value) => {
    const c = value as Compiled;
    if (c.ok) keep(key, c, size, { op: "compile", ...of });
    keep(checkKey(input.text), c.ok ? ({ ok: true } satisfies Verdict) : c, size, { op: "check", ...of });
  });
}

// ── a text checked ──────────────────────────────────────────────────────────────────────────
/** After the compiles asked for, before what only a level of the canvas waits for. */
const CHECK = 0.5;
/** The checks started here for texts just compiled, by text: let go when no compile of the text
 *  is kept any more (it was typed over). */
const checking = new Map<string, Handle<Verdict>>();
function checkAfter(text: string, flow: string | null) {
  if (!WORKERS || checking.has(text)) return;
  const h = requestVerdict(text, { flow, priority: CHECK });
  if (h.done) return;
  checking.set(text, h);
  h.promise.then(
    () => checking.delete(text),
    () => checking.delete(text),
  );
}

/** Whether `text` is taken: worked out once per text, off the page's thread, and kept. Asked for
 *  now (a save, a deploy, a pane's mistakes), it goes before what is read ahead. */
export function requestVerdict(text: string, opts: Asked = {}): Handle<Verdict> {
  const input = checkInputOf(text);
  return asked<Verdict>("heavy", { op: "check", input }, checkKey(text), text.length, () => check_text(input) as Verdict, { label: "check", ...opts });
}

/** The verdict on `text` if it is had already. */
export function verdictNow(text: string): Verdict | undefined {
  return results.get(checkKey(text))?.value as Verdict | undefined;
}

/** `text`'s compile held to the check, if both are had already (without workers: worked out
 *  now): never starts a worker. Its steps alone are not an answer here. */
export function checkedNow(text: string): Compiled | undefined {
  const c = compiledNow(text);
  if (!c || !c.ok) return c;
  const v = verdictNow(text) ?? (WORKERS ? undefined : requestVerdict(text).value);
  return v === undefined ? undefined : v.ok ? c : v;
}

/** {@link requestCompiled}, held to the check: `text`'s steps when it is taken, else what the
 *  check refuses it with, as a compile that failed. For what must not go on with a text not
 *  checked: a canvas that can be edited, its mistakes shown, a save, a deploy. With neither its
 *  steps nor its verdict had or on the way, both come from one pass over the text ({@link whole});
 *  else each is waited for where it is. */
export function requestChecked(text: string, layout?: unknown, opts: Asked = {}): Handle<Compiled> {
  const said = verdictNow(text);
  if (said && !said.ok) return doneWith<Compiled>(said);
  const { key, input } = keyFor(text, layout);
  if (!opts.apart && !said && !results.has(key) && !inflight.has(key) && !inflight.has(checkKey(text))) return whole(key, input, opts);
  return andThen(requestCompiled(text, layout, opts), (c) => (c.ok ? andThen(requestVerdict(text, opts), (v) => doneWith<Compiled>(v.ok ? c : v)) : doneWith(c)));
}

/** What a canvas is drawn from: `checked`, its text's steps once the text is taken (any canvas
 *  that can be edited, saved or sent); `steps`, its steps as soon as they are lowered, for a
 *  canvas that is only read. */
export type Held = "checked" | "steps";

/** {@link requestChecked} (or, `held` to its steps alone, {@link requestCompiled}), for who waits
 *  to the end (or until `opts.signal` aborts). */
export function compiled(text: string, layout?: unknown, opts: Asked = {}, held: Held = "checked"): Promise<Compiled> {
  const h = held === "steps" ? requestCompiled(text, layout, opts) : requestChecked(text, layout, opts);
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
 *  flow again (minutes for a very large one, measured), and only a level of the
 *  canvas waits for it: what a deploy or a save needs goes before it. */
export function requestGraph<G>(text: string, every = false, opts: Asked = {}): Handle<G> {
  return asked<G>("heavy", { op: "graph", text, every }, `graph${SEP}${every ? 1 : 0}${SEP}${text}`, text.length, () => holon_graph(text, every) as G, { label: "statements", priority: BEHIND, ...opts });
}

/** Where a writing stands among what waits: after what a canvas asks for now (its facts, a
 *  compile), before a check and what is read ahead. */
const WRITING = 0.25;
/** The last writings' answers, each under its canvas state's key (a 32-character digest:
 *  holonText.ts's writtenState): the text, or the printer's refusal when it is its verdict on
 *  that state (a canvas that can't be written as text takes as long to refuse as to write). A
 *  few: a state per tab shown lately, the one used longest ago let go first. What it holds is
 *  the texts (each the size of the flow's code) and their lines. */
const KEEP_WRITINGS = 4;
const writings = new Map<string, { value: unknown } | { refused: Refused }>();
function writingKept(key: string, said: { value: unknown } | { refused: Refused }) {
  writings.delete(key);
  writings.set(key, said);
  for (const k of [...writings.keys()].slice(0, -KEEP_WRITINGS)) writings.delete(k);
}

/** A canvas written as text. `direct` prints it here, where there are no workers.
 *  `state`: what stands for the canvas state written (holonText.ts's, the one place that makes
 *  it): every asker of one state shares one request, started once, and its answer or refusal
 *  is kept, so a state is written once whoever asks and whenever (the code pane, the
 *  Inspector's line, the statements view, a save, a deploy). Seen without it, 2026-12-07: one
 *  change of a very large canvas written three times over two minutes, each refused alike.
 *  The canvas is only written out to be sent (`docOf`, megabytes) by the asker that starts it. */
export function requestPrinted<P = string>(name: string | null, docOf: () => unknown, names: Record<string, string>, bindings: Record<string, string> | null, direct: () => P, opts: Asked & { lines?: boolean; state?: string } = {}): Handle<P> {
  const key = opts.state === undefined ? null : `print${SEP}${opts.lines ? 1 : 0}${SEP}${opts.state}`;
  const had = key === null ? undefined : writings.get(key);
  if (had) {
    // Used now: the last to be let go.
    writings.delete(key!);
    writings.set(key!, had);
    return "refused" in had ? failedWith<P>(had.refused) : doneWith(had.value as P);
  }
  const asks = { label: "write the text", priority: WRITING, ...opts };
  const ask = (doc: string, size: number) => {
    const h = asked<P>("heavy", { op: "print", name, doc, names, bindings, lines: opts.lines }, key, size, direct, asks, key === null ? undefined : (value) => writingKept(key, { value }));
    if (key !== null) h.promise.catch((e: unknown) => e instanceof Refused && e.verdict && writingKept(key, { refused: e }));
    return h;
  };
  // Without workers, or joining one already asked: the canvas is not written out again.
  if (!WORKERS || (key !== null && inflight.has(key))) return ask("", 0);
  let json: string;
  try {
    json = JSON.stringify(docOf());
  } catch (e) {
    return failedWith<P>(e);
  }
  return ask(json, json.length);
}

/** What keeping a canvas sends beside its text (keptFlow.ts's flowToKeep): the code its text
 *  compiles to and where its nodes were moved, read off the canvas beside the text's steps: the
 *  worker's last compile when it was of this text, else its steps lowered for it (not checked
 *  again: who keeps waits for the text's one verdict). `direct`: where there are no workers. */
export function requestKept<K>(canvasOf: () => unknown, text: string, direct: () => K, opts: Asked = {}): Handle<K> {
  const input = inputOf(text, null);
  if (!WORKERS) return asked<K>("heavy", { op: "keep", canvas: "", input }, null, 0, direct, opts);
  let json: string;
  try {
    json = JSON.stringify(canvasOf());
  } catch (e) {
    return failedWith<K>(e);
  }
  return asked<K>("heavy", { op: "keep", canvas: json, input }, null, text.length, direct, { label: "keep the flow", ...opts });
}

/** What a canvas declares (its server, what it would ask for, where its secrets go), worked out
 *  off the page's thread: App.tsx asks for a canvas too large to work out between two frames. */
export function requestFacts<F>(docOf: () => unknown, port: string, args: [string[], string[], string[], string | undefined], direct: () => F, opts: Asked = {}): Handle<F> {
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
  writings.clear();
  for (const h of checking.values()) h.release();
  checking.clear();
  results.clear();
  layoutsOf.clear();
  keysHeld.compile.clear();
  keysHeld.check.clear();
}
