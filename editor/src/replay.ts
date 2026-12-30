// Replaying a logged run on the canvas, node by node. A flow log entry (holon-server's
// recorder.rs) holds everything the run depended on: the request record, the state it read, and
// the sourced values (clock, random, the request, the new file). Evaluation is deterministic, so feeding those back
// in and evaluating each node in dependency order reproduces exactly what every node computed.
// Except where a secret or a token went in: the log never holds those (a placeholder stands in),
// so a node fed one is shown with what the run recorded it produced, not recomputed. The same
// for a holon (a placed composite) that reads from outside inside it, a clock, a secret, state,
// the network: the replay has none of those to give it, so it shows what the run recorded.
//
// Which nodes run follows core: from the run's answer and effects back through what each needs,
// a choice (`guard`, `coalesce`) needing only what core's choice rule (through wasm) says, so a
// branch the run didn't take shows as not run, not as run with nothing.
//
// Evaluation itself is passed in (`evalNode`), so this is testable without a real evaluator.

import { asksHostPrimitives, choiceNext, heldStep, madeWhenTied, type WParam, type WPort, type WValue } from "./holon";
import { components } from "./derive";
import { stable } from "./textSync";

export type ReplayNode = {
  id: string;
  data: { name: string; body: { kind: string }; params: WParam[]; inputs: WPort[]; outputs: WPort[] };
};
export type ReplayEdge = { source: string; target: string; sourceHandle?: string | null; targetHandle?: string | null };

/** The parts of a log entry a replay needs (server.ts's LogEntry has more). */
export type ReplayInput = {
  kind: string;
  route: string | null;
  request: WValue | null;
  sourced: [string, WValue][];
  state_before: Record<string, WValue>;
  /** A resumed part's delivered events, by waiting point. */
  events?: Record<string, WValue>;
  /** The waiting points the run is parked at, nothing delivered to them yet. */
  parked?: string[] | null;
  /** The secrets the run was given: the version and fingerprint its marks name (`v3 #a1b2c3d4`). */
  secrets?: Record<string, string>;
};

/** What one node computed: its inputs as they arrived, and its outputs. `recorded`: the outputs
 *  are the run's own, from its log, because an input carried a secret or token placeholder.
 *  `placeholder`: such a node the log has no record for, recomputed from the placeholder, so its
 *  outputs may differ from the run's. */
export type NodeTrace = {
  inputs: (WValue | null)[];
  outputs: (WValue | null)[];
  recorded?: boolean;
  placeholder?: boolean;
  /** Its part in a failed run, once diagnosed (`diagnose`). */
  issue?: Issue;
};

/** The marks the log writes in place of a value it never holds, by how each begins: a secret's, a
 *  token's, that of a value the run computed from a secret (`‹derived #7c1e9a02›`), a file's kept
 *  by hash, and a value under a key its flow never keeps (`‹never_keep:cvc›`, by place, as the
 *  server's `secrets::MARKED`). */
export const PLACEHOLDER_KINDS = ["‹secret:", "‹token:", "‹derived #", "‹respelled:", "‹file:", "‹never_keep:"] as const;

/** Whether `v` carries a placeholder anywhere (the log's redaction): one of `PLACEHOLDER_KINDS`. */
export function hasPlaceholder(v: WValue | null): boolean {
  if (v === null) return false;
  switch (v.type) {
    case "Text":
      return PLACEHOLDER_KINDS.some((kind) => v.value.includes(kind));
    case "List":
      return v.value.some(hasPlaceholder);
    case "Record":
      return v.value.some(([, x]) => hasPlaceholder(x));
    case "Effect":
      return hasPlaceholder(v.value.payload);
    case "Sum":
      return hasPlaceholder(v.value.payload);
    default:
      return false;
  }
}

export type Replay = {
  /** The nodes the run went through, in the order they were evaluated. */
  order: string[];
  traces: Map<string, NodeTrace>;
  /** The nodes of the run's group it didn't run, each with the choice that skipped it (`null`
   *  when none did: a cycle, or nothing the run needed uses it). */
  notRun: Map<string, string | null>;
  /** The nodes the walk evaluated and core holds back (core's `held`, through the wasm): the run
   *  noted each as a step, and didn't run it. Each is in `notRun` too, and says why: its tie didn't
   *  arrive (`trigger`: the run didn't reach it), or an input wired to it didn't (`input`). */
  held?: Map<string, "trigger" | "input">;
  /** The nodes waiting on a waiting point the run is parked at (core's pending): fed by it, or by
   *  a node that waits, so not run until the event comes. Each is in `notRun` too; the waiting
   *  point itself ran (it was told "not yet") and is not among them. */
  waiting?: Set<string>;
};

const frozen = (params: WParam[], name: string) => {
  const p = params.find((x) => x.name === name);
  return p && p.kind === "Frozen" ? p.value : undefined;
};

/**
 * The flow's state as of a step: what the run read at its start, and what it holds once the
 * state writes evaluated so far (`store_write` nodes up to and including `step`; all of them for
 * `null`) are applied. The host commits writes when the run finishes, so "after" at the last step
 * is the state the next run sees.
 */
export function stateAtStep(
  before: Record<string, WValue>,
  run: Pick<Replay, "order" | "traces">,
  nodes: ReplayNode[],
  step: number | null,
): { after: Record<string, WValue>; changed: string[] } {
  const upTo = step === null ? run.order.length - 1 : step;
  const after = { ...before };
  const changed = new Set<string>();
  // A write is a `store_write` effect any node put out: a store_write's own, or one coming out of
  // a holon that writes inside it.
  run.order.slice(0, upTo + 1).forEach((id) => {
    if (!nodes.some((x) => x.id === id)) return;
    for (const out of run.traces.get(id)?.outputs ?? []) {
      if (out?.type !== "Effect" || !out.value.sink.startsWith("store_write:")) continue;
      const key = out.value.sink.slice(out.value.sink.indexOf(":") + 1);
      after[key] = out.value.payload;
      if (JSON.stringify(before[key] ?? null) !== JSON.stringify(out.value.payload)) changed.add(key);
    }
  });
  return { after, changed: [...changed].sort() };
}

/** One item of a collection a run touched. `before`: what it held when the run started, as the
 *  run read it (`null`: no such item); `undefined` when the run didn't read it, so the log
 *  doesn't say. `after`: what the steps so far wrote (`null`: deleted); `undefined` when
 *  unwritten. */
export type ItemChange = { key: string; before?: WValue | null; after?: WValue | null; read: boolean };

/** A collection as a run saw and changed it: its root when the run started (a state cell under
 *  `#collection:<name>`, the hash of its content), the items it read or wrote, and its listings. */
export type CollectionAtStep = {
  name: string;
  root: string | null;
  items: ItemChange[];
  listed: { prefix: string; after: string | null; count: number }[];
};

const COLLECTION_CELL = "#collection:";

/** Whether state key `k` is a collection's root (shown as its collection, not as a cell). */
export const isCollectionCell = (k: string) => k.startsWith(COLLECTION_CELL);

/**
 * The collections a run touched, as of `step` (all of it for `null`): the items it read, with
 * what each held, and the puts and deletes evaluated so far. Built from the log (its reads, its
 * state before) and the replay (each `collection_put`/`collection_delete` node's effect), the
 * way `stateAtStep` builds a state cell's change from `store_write`.
 */
export function collectionsAtStep(
  entry: { state_before: Record<string, WValue>; reads?: { request: WValue; answer: WValue | null }[] },
  run: Pick<Replay, "order" | "traces"> | null,
  nodes: ReplayNode[],
  step: number | null,
): CollectionAtStep[] {
  const byName = new Map<string, CollectionAtStep>();
  const of = (name: string) => {
    let c = byName.get(name);
    if (!c) {
      const cell = entry.state_before[COLLECTION_CELL + name];
      c = { name, root: cell?.type === "Text" ? cell.value : null, items: [], listed: [] };
      byName.set(name, c);
    }
    return c;
  };
  const item = (c: CollectionAtStep, key: string) => {
    let i = c.items.find((x) => x.key === key);
    if (!i) {
      i = { key, read: false };
      c.items.push(i);
    }
    return i;
  };
  const field = (v: WValue | null | undefined, k: string) => (v?.type === "Record" ? (v.value.find(([x]) => x === k)?.[1] ?? null) : null);
  const text = (v: WValue | null) => (v?.type === "Text" ? v.value : null);

  for (const k of Object.keys(entry.state_before)) if (isCollectionCell(k)) of(k.slice(COLLECTION_CELL.length));
  for (const r of entry.reads ?? []) {
    const name = text(field(r.request, "collection"));
    if (!name) continue;
    const key = text(field(r.request, "get"));
    if (key !== null) {
      const i = item(of(name), key);
      i.before = r.answer;
      i.read = true;
      continue;
    }
    const list = field(r.request, "list");
    if (list) {
      const count = r.answer?.type === "Record" ? r.answer.value.length : 0;
      of(name).listed.push({ prefix: text(field(list, "prefix")) ?? "", after: text(field(list, "after")), count });
    }
  }
  const upTo = step === null ? (run?.order.length ?? 0) - 1 : step;
  // Puts and deletes are the effects any node put out: a collection node's own, or a holon's.
  const effects = (run?.order.slice(0, upTo + 1) ?? [])
    .filter((id) => nodes.some((x) => x.id === id))
    .flatMap((id) => run!.traces.get(id)?.outputs ?? []);
  for (const out of effects) {
    if (out?.type !== "Effect") continue;
    const [sink, name] = [out.value.sink.split(":")[0], out.value.sink.slice(out.value.sink.indexOf(":") + 1)];
    if (sink === "collection_put") {
      const key = text(field(out.value.payload, "key"));
      if (key !== null) item(of(name), key).after = field(out.value.payload, "value");
    } else if (sink === "collection_delete") {
      const key = text(out.value.payload);
      if (key !== null) item(of(name), key).after = null;
    }
  }
  for (const c of byName.values()) c.items.sort((a, b) => (a.key < b.key ? -1 : a.key > b.key ? 1 : 0));
  return [...byName.values()].sort((a, b) => (a.name < b.name ? -1 : 1));
}

/** Whether a run changed an item: it wrote it, and (when the log says what was there) wrote
 *  something else. A write over an item it never read counts: the log can't tell otherwise. */
export const itemChanged = (i: ItemChange) =>
  i.after !== undefined && (i.before === undefined || JSON.stringify(i.after) !== JSON.stringify(i.before));

/** When one node ran, in microseconds from the run's start, and in which round of the run
 *  (holon-server's NodeTiming; `round` absent from servers before rounds). */
export type NodeTiming = {
  path: number[];
  start_us: number;
  end_us: number;
  round?: number;
  /** What the node produced (servers before this, or an output too large, leave it out). */
  outputs?: (WValue | null)[];
  /** Why it gave nothing, when the host knows (a js engine out of fuel, a trap). */
  reason?: string;
};

/** Which of the deployed flow's traces places a run's steps, and how deep they sit: its route,
 *  where the trace has one of that name (a request's route, or the label of the handler that
 *  started it: `every 2s`, `on file inbox`, `on mail remit`, `WebSocket /room/:name message`,
 *  `action reset`…; a run that went on from a wait keeps its first part's), one level down,
 *  inside its handler unit; else the whole flow's (`"*"`), at the top. One rule, with no list of
 *  kinds (R151), as holon-author's agent.rs `run_trace`: `placed.fixture.json`, from the server's
 *  test of a run of every kind, holds the two together. */
export function placedBy(entry: { route: string | null }, trace: Record<string, string[]> | undefined): { key: string; depth: 1 | 2 } {
  return entry.route && trace && Object.hasOwn(trace, entry.route) ? { key: entry.route, depth: 2 } : { key: "*", depth: 1 };
}

/** The canvas node a recorded step path belongs to: its own, or, for a step inside one (a
 *  function's write), the node holding it (holon-author's agent.rs `node_of_path`). */
function nodeHolding(
  entry: { kind: string; route: string | null },
  trace: Record<string, string[]> | undefined,
): (path: number[]) => string | undefined {
  const { key, depth } = placedBy(entry, trace);
  const map = trace?.[key];
  return (path) => {
    if (!map || path.length < depth || (depth === 2 && path[0] !== 0)) return undefined;
    return map[path[depth - 1]];
  };
}

/** An effect a run held and didn't make, as the server noted it (holon-server's recorder.rs
 *  `Skipped`, R99): the effect, as `performed` names one; why (`read`: a read found nothing,
 *  `missing`: a value lacked a field or an item, `failed`: a `throw` or a module, `withheld`: where
 *  it began may be computed from a secret, `refused`: made, and the host refused it); the step
 *  that would have made it (`at`) and the one where its absence began (`from`, and its `leaf`);
 *  where that step is a read, its place in the entry's `reads`; whether the record sees no
 *  further than `from` (`unseen`); and a refusal's rule. */
export type SkippedNote = { effect: string; level: string; at?: number[]; from?: number[]; leaf?: string; read?: number; unseen?: boolean; rule?: string };

/** An effect a run held and didn't make, said: the node that would have made it (`null` for one
 *  with no step to stand at, a refused or a withheld one), the effect, and why. The effect is
 *  named by that node, as the canvas shows it (`collection_put "tasks"`); one with no node by the
 *  record's name for it (`DbWrite("shop/orders")`), as explain says such a note. */
export type Held = { id: string | null; effect: string; reason: string };

/** A step as explain names it (holon-author's agent.rs `node_name`): its leaf, and the first of
 *  the parameters that tell it apart, as JSON. */
export function stepName(n: { data: { name: string; params: WParam[] } }): string {
  for (const k of ["name", "key", "collection", "host", "value"]) {
    const p = n.data.params.find((q) => q.kind === "Frozen" && q.name === k && q.value !== "");
    if (p?.kind === "Frozen") return `${n.data.name} ${JSON.stringify(p.value)}`;
  }
  return n.data.name;
}

/** A read's key as the record keeps what it asked: `seen[k2]`, or `seen[*]` for a listing
 *  (holon-author's agent.rs `read_key`). */
function readKey(request: WValue | null | undefined): string | null {
  const text = (name: string) => {
    const v = request?.type === "Record" ? request.value.find(([k]) => k === name)?.[1] : undefined;
    return v?.type === "Text" ? v.value : null;
  };
  const collection = text("collection");
  if (collection === null) return null;
  const get = text("get");
  return get === null ? `${collection}[*]` : `${collection}[${get}]`;
}

/**
 * Why an effect wasn't made, in words, from the server's note of it: the step where its absence
 * began (`from`, its node), what a read asked (the entry's `reads`), and a failed step's own
 * reason. Explain's words (holon-author's agent.rs `skipped_why`): `skipped.fixture.json`, written
 * by its test, holds the two to the same.
 */
export function heldWhy(note: SkippedNote, from: { data: { name: string; params: WParam[] } } | undefined, reads: { request: WValue }[] | undefined, reason: string | undefined): string {
  const name = from ? stepName(from) : note.leaf || "a step";
  const seen = note.unseen ? ", as far as the record sees" : "";
  switch (note.level) {
    case "read": {
      const key = note.read === undefined ? null : readKey(reads?.[note.read]?.request);
      return key === null ? `${name} found nothing${seen}` : `${name} found nothing at ${key}${seen}`;
    }
    case "missing":
      return `${name} gave nothing: what it read lacked it${seen}`;
    case "failed":
      return reason ? `${name} failed: ${reason}${seen}` : `${name} failed${seen}`;
    case "withheld":
      return "withheld: where it stopped may be computed from a secret";
    case "refused":
      return `refused: ${note.rule || "?"}`;
    default:
      return note.level;
  }
}

/** Why a step failed, as the run recorded it, from its last round: its own `reason`, or one of a
 *  step inside it (a js node's engine: its failure, or a body's exception, the engine's
 *  `{ error }` answer), as explain reads it (holon-author's agent.rs `recorded`). */
function failedReason(timeline: NodeTiming[] | undefined, path: number[]): string | undefined {
  const steps = timeline ?? [];
  const last = Math.max(0, ...steps.map((t) => t.round ?? 0));
  const within = (p: number[]) => p.length >= path.length && path.every((x, i) => p[i] === x);
  for (const t of steps.filter((s) => (s.round ?? 0) === last && within(s.path))) {
    if (t.reason) return t.reason;
    const error = t.path.length > path.length ? engineError(t.outputs) : undefined;
    if (error !== undefined) return error;
  }
  return undefined;
}

/** The error a js engine's step answered with, when its answer (its first output; a second,
 *  where it has one, is its failure) is the engine's record: `{ error }` with where the engine
 *  placed it (`line`, `col`, core's `js_answer`), or `{ value }` with no error. A body's
 *  exception, its position said as the body's (holon-author's agent.rs `engine_error`). */
function engineError(outputs: (WValue | null)[] | undefined): string | undefined {
  if (outputs === undefined || outputs.length < 1 || outputs.length > 2) return undefined;
  const [record] = outputs;
  if (record?.type !== "Record" || !record.value.every(([k]) => ["error", "value", "line", "col"].includes(k))) return undefined;
  const field = (k: string) => (record.value.find(([f]) => f === k)?.[1] as { value?: unknown } | null | undefined)?.value;
  const [error, line, col] = [field("error"), field("line"), field("col")];
  if (typeof error !== "string") return undefined;
  return typeof line === "number" && typeof col === "number" ? `${bodyPosition(error)} (the body's line ${line}, col ${col})` : bodyPosition(error);
}

/** The engine's position in a message, said as the body's, and only its first line
 *  (holon-author's agent.rs `body_position`): Boa writes `at line L, col C (native)` for a syntax
 *  error and `(unknown at :L:C)` for a frame, both counted in the source the engine was given,
 *  whose line 1 is the js statement's header line. */
export function bodyPosition(message: string): string {
  const first = (message.split(/\r?\n/)[0] ?? message).replace(/(?: \(native\))+$/, "");
  const frame = first.indexOf(" (unknown at :");
  if (frame >= 0) {
    const tail = first.slice(frame + " (unknown at :".length).replace(/\)+$/, "");
    const colon = tail.indexOf(":");
    const [l, c] = colon >= 0 ? [tail.slice(0, colon), tail.slice(colon + 1)] : [tail, ""];
    return `${first.slice(0, frame)} (the body's line ${l}, col ${c})`;
  }
  const at = first.indexOf(" at line ");
  return at >= 0 ? `${first.slice(0, at)} (the body's line ${first.slice(at + " at line ".length)})` : first;
}

/**
 * Each effect the run held and didn't make, from the server's notes (`skipped`): on the node that
 * would have made it, and why. Read, never worked out again: the server's walk saw each step, and
 * the record may not keep one (a value too large to record), which a walk here would take for one
 * that gave nothing.
 */
export function heldEffects(
  entry: { kind: string; route: string | null; skipped?: SkippedNote[]; reads?: { request: WValue }[]; timeline?: NodeTiming[] },
  trace: Record<string, string[]> | undefined,
  nodes: ReplayNode[],
): Held[] {
  const at = nodeHolding(entry, trace);
  const { depth } = placedBy(entry, trace);
  return (entry.skipped ?? []).map((note) => {
    const fromId = note.from?.length ? at(note.from) : undefined;
    const from = fromId ? nodes.find((n) => n.id === fromId) : undefined;
    // A failed step's reason is its node's, as explain reads it: the node's own, or a step's inside.
    const reason = note.level === "failed" && fromId !== undefined && note.from ? failedReason(entry.timeline, note.from.slice(0, depth)) : undefined;
    const id = note.at?.length ? at(note.at) : undefined;
    const node = id !== undefined ? nodes.find((n) => n.id === id) : undefined;
    return { id: node ? node.id : null, effect: node ? stepName(node) : note.effect, reason: heldWhy(note, from, entry.reads, reason) };
  });
}

/** A run's step paths, as the server records them, against canvas node ids. `trace` comes with
 *  the deployed flow: for each route or clock (or `"*"` for a whole-flow unit), which canvas node
 *  is each child of the unit as stored (canonical order). A request's or a clock's steps sit one
 *  level down, inside its handler unit (`[0, k]`); a whole-flow unit's at the top (`[k]`). */
function nodeAtPath(
  entry: { kind: string; route: string | null },
  trace: Record<string, string[]> | undefined,
): (path: number[]) => string | undefined {
  const { key, depth } = placedBy(entry, trace);
  const map = trace?.[key];
  return (path) => {
    if (!map || path.length !== depth || (depth === 2 && path[0] !== 0)) return undefined;
    return map[path[depth - 1]];
  };
}

/** One step inside a canvas node (a holon's own node, or a template's) as a run recorded it. */
export type InnerStep = { child: number; outputs: (WValue | null)[] | null; start_us: number; end_us: number };

/**
 * What the nodes inside canvas node `nodeId` did in a run, one level down (the log keeps that
 * level: holon-server's Timer::DEPTH), from its final round, in the order they started. `child` is
 * the index into the node's own unit's children. Empty when the log doesn't go that deep (runs
 * logged before it did) or the trace can't place the node.
 */
export function innerSteps(
  entry: { kind: string; route: string | null; timeline?: NodeTiming[] },
  trace: Record<string, string[]> | undefined,
  nodeId: string,
): InnerStep[] {
  const { key, depth } = placedBy(entry, trace);
  const map = trace?.[key];
  const k = map ? map.indexOf(nodeId) : -1;
  if (k < 0) return [];
  const prefix = depth === 2 ? [0, k] : [k];
  const last = Math.max(0, ...(entry.timeline ?? []).map((t) => t.round ?? 0));
  return (entry.timeline ?? [])
    .filter((t) => (t.round ?? 0) === last && t.path.length === prefix.length + 1 && prefix.every((p, i) => t.path[i] === p))
    .sort((a, b) => a.start_us - b.start_us)
    .map((t) => ({ child: t.path[prefix.length], outputs: t.outputs ? t.outputs.map((o) => o ?? null) : null, start_us: t.start_us, end_us: t.end_us }));
}

/** One outbound request a run made, by the canvas node that made it. */
export type NodeExchange = {
  id: string;
  round: number;
  request: WValue;
  response: WValue;
  start_us: number;
  end_us: number;
};

/** The run's outbound requests, round by round, each placed on its canvas node (one the trace
 *  can't place is left out). */
export function nodeExchanges(
  entry: { kind: string; route: string | null; rounds?: { exchanges: { path: number[]; request: WValue; response: WValue; start_us: number; end_us: number }[] }[] },
  trace: Record<string, string[]> | undefined,
): NodeExchange[] {
  const at = nodeAtPath(entry, trace);
  return (entry.rounds ?? []).flatMap((r, round) =>
    r.exchanges.flatMap((x) => {
      const id = at(x.path);
      return id ? [{ id, round, request: x.request, response: x.response, start_us: x.start_us, end_us: x.end_us }] : [];
    }),
  );
}

/** What each `http_request` (or `http_upload`, `http_stream`, `flow_call`, `flow_start`) node was answered, from the run's record: the last answer it got,
 *  which is the one its final round used. Replay feeds these back instead of calling anything. */
export function recordedResponses(exchanges: NodeExchange[]): Map<string, WValue> {
  const out = new Map<string, WValue>();
  for (const x of exchanges) out.set(x.id, x.response);
  return out;
}

/** The lines of a span of a file, without their line endings, as the server reads them
 *  (ranges.rs `lines_of`). */
export function linesOf(text: string): string[] {
  return (text.match(/[^\n]*\n|[^\n]+$/g) ?? []).map((line) => line.replace(/\r?\n$/, ""));
}

/** What each collection or file read (`collection_get`, `collection_list`, `file_read`,
 *  `file_list`, `file_handle`, `file_lines`, `file_slice`) was answered, by canvas node, from the
 *  run's record: replay answers them from here, as the run found the collection or folder. A read
 *  that found nothing is left out, and replays as nothing; part of a file answers with the text
 *  the log keeps with its range (or the lines of it); a file or a range the log keeps by hash
 *  replays as a placeholder naming it, as a secret does, and what it feeds shows what the run
 *  recorded. */
export function recordedReads(
  entry: {
    kind: string;
    route: string | null;
    reads?: { path: number[]; request?: WValue; answer: WValue | null; file?: { hash: string; size: number; range?: { start: number; end: number; text?: string } } }[];
  },
  trace: Record<string, string[]> | undefined,
): Map<string, WValue> {
  const out = new Map<string, WValue>();
  const at = nodeAtPath(entry, trace);
  const field = (v: WValue | null | undefined, k: string) => (v?.type === "Record" ? (v.value.find(([x]) => x === k)?.[1] ?? null) : null);
  const text = (v: WValue | null) => (v?.type === "Text" ? v.value : "?");
  for (const r of entry.reads ?? []) {
    const id = at(r.path);
    if (!id) continue;
    const folder = text(field(r.request, "folder"));
    const range = r.file?.range;
    if (range) {
      const lines = field(r.request, "lines");
      const name = text(field(lines ?? field(r.request, "slice"), "name"));
      if (range.text === undefined) out.set(id, { type: "Text", value: `‹file:${folder}/${name}, bytes ${range.start}..${range.end}, kept by hash›` });
      else if (lines) out.set(id, { type: "List", value: linesOf(range.text).map((value): WValue => ({ type: "Text", value })) });
      else out.set(id, { type: "Text", value: range.text });
    } else if (r.answer !== null) out.set(id, r.answer);
    else if (r.file) out.set(id, { type: "Text", value: `‹file:${folder}/${text(field(r.request, "read"))}, ${r.file.size} bytes, kept by hash›` });
  }
  return out;
}

/**
 * The server's per-step timings, by canvas node. `trace` comes with the deployed flow: for each
 * route (or `"*"` for a whole-flow unit), which canvas node is each child of the unit as stored
 * (canonical order). A request's steps sit one level down, inside its endpoint (`[0, k]`); a
 * whole-flow unit's at the top (`[k]`).
 */
export function nodeTimings(
  entry: { kind: string; route: string | null; timeline?: NodeTiming[] },
  trace: Record<string, string[]> | undefined,
): Map<string, { start_us: number; end_us: number }> {
  const out = new Map<string, { start_us: number; end_us: number }>();
  const at = nodeAtPath(entry, trace);
  // The final round is the one whose outputs and effects counted; earlier rounds ran with
  // answers still missing.
  const last = Math.max(0, ...(entry.timeline ?? []).map((t) => t.round ?? 0));
  for (const t of entry.timeline ?? []) {
    if ((t.round ?? 0) !== last) continue;
    const id = at(t.path);
    if (id) out.set(id, { start_us: t.start_us, end_us: t.end_us });
  }
  return out;
}

/** The canvas nodes in the order the run evaluated them (its final round's start times). */
export function executionOrder(timings: Map<string, { start_us: number; end_us: number }>): string[] {
  return [...timings.entries()].sort(([, a], [, b]) => a.start_us - b.start_us).map(([id]) => id);
}

/** What each node produced in the run's final round, by canvas node, where the log has it. */
export function nodeOutputs(
  entry: { kind: string; route: string | null; timeline?: NodeTiming[] },
  trace: Record<string, string[]> | undefined,
): Map<string, (WValue | null)[]> {
  const out = new Map<string, (WValue | null)[]>();
  const at = nodeAtPath(entry, trace);
  const last = Math.max(0, ...(entry.timeline ?? []).map((t) => t.round ?? 0));
  for (const t of entry.timeline ?? []) {
    if ((t.round ?? 0) !== last || !t.outputs) continue;
    const id = at(t.path);
    if (id) out.set(id, t.outputs.map((o) => o ?? null));
  }
  return out;
}

/** How a clock's period is written in its label: `2s`, `5m`, `1h`, `1d`, the largest unit it is a
 *  whole number of (core's `period_text`). */
export function periodText(seconds: number): string {
  for (const [per, unit] of [[86_400, "d"], [3_600, "h"], [60, "m"]] as const) {
    if (seconds % per === 0) return `${seconds / per}${unit}`;
  }
  return `${seconds}s`;
}

/** An `on_file` node's label, as the log names its handler's runs: `on file inbox`, `on file
 *  inbox deleted`, `on file inbox matching "*.csv"` (core's `FileTrigger::label`). */
export function fileLabel(params: ReplayNode["data"]["params"]): string {
  const matching = frozen(params, "matching") ?? "";
  return `on file ${frozen(params, "folder") ?? ""}${frozen(params, "on") === "deleted" ? " deleted" : ""}${matching ? ` matching ${JSON.stringify(matching)}` : ""}`;
}

/** An `on_mail` node's label, as the log names its handler's runs: `on mail remit` (core's
 *  `mail_label`). */
export function mailLabel(params: ReplayNode["data"]["params"]): string {
  return `on mail ${frozen(params, "mail") ?? ""}`;
}

/** An `on_feed` node's label, as the log names its handler's runs: `on feed prices` (core's
 *  `feed_label`). */
export function feedLabel(params: ReplayNode["data"]["params"]): string {
  return `on feed ${frozen(params, "feed") ?? ""}`;
}

/** A `websocket` node's label, as the log names its block's runs: `WebSocket /room/:name message`
 *  (core's `socket_label`). */
export function socketLabel(params: ReplayNode["data"]["params"]): string {
  return `WebSocket ${frozen(params, "path") ?? ""} ${frozen(params, "on") ?? ""}`;
}

/** An `on_queue` node's label, as the log names its handler's runs: `on queue payout_events`
 *  (core's `queue_label`). */
export function queueLabel(params: ReplayNode["data"]["params"]): string {
  return `on queue ${frozen(params, "queue") ?? ""}`;
}

/**
 * Which nodes a run touched: for a request, the group holding the request node of its route
 * (`"GET /todos/:id"`); for a clock's tick, the group holding its `every` node (`"every 2s"`);
 * for a file handler's run, the group holding its `on_file` node (`"on file inbox"`), a mail
 * handler's its `on_mail` node (`"on mail remit"`), a feed handler's its `on_feed` node (`"on feed
 * prices"`), a queue handler's its `on_queue` node (`"on queue payout_events"`), a websocket
 * block's its `websocket` node (`"WebSocket /room/:name message"`); for an action's, the group
 * holding its
 * `action` node (`"action reset"`); for anything else (a flow's tick, a trigger, a flow of
 * `on file` lines), the whole canvas.
 */
export function runGroup(nodes: ReplayNode[], edges: ReplayEdge[], entry: ReplayInput): string[] {
  if (entry.kind === "trigger" && entry.route) {
    const action = nodes.find((n) => n.data.name === "action" && n.data.body.kind === "Template" && `action ${frozen(n.data.params, "name") ?? ""}` === entry.route);
    if (!action) return [];
    return components(nodes, edges).find((ids) => ids.includes(action.id)) ?? [];
  }
  if (entry.kind === "file" && entry.route) {
    const onFile = nodes.find((n) => n.data.name === "on_file" && n.data.body.kind === "Template" && fileLabel(n.data.params) === entry.route);
    if (!onFile) return [];
    return components(nodes, edges).find((ids) => ids.includes(onFile.id)) ?? [];
  }
  if (entry.kind === "mail" && entry.route) {
    const onMail = nodes.find((n) => n.data.name === "on_mail" && n.data.body.kind === "Template" && mailLabel(n.data.params) === entry.route);
    if (!onMail) return [];
    return components(nodes, edges).find((ids) => ids.includes(onMail.id)) ?? [];
  }
  if (entry.kind === "feed" && entry.route) {
    const onFeed = nodes.find((n) => n.data.name === "on_feed" && n.data.body.kind === "Template" && feedLabel(n.data.params) === entry.route);
    if (!onFeed) return [];
    return components(nodes, edges).find((ids) => ids.includes(onFeed.id)) ?? [];
  }
  if (entry.kind === "queue" && entry.route) {
    const onQueue = nodes.find((n) => n.data.name === "on_queue" && n.data.body.kind === "Template" && queueLabel(n.data.params) === entry.route);
    if (!onQueue) return [];
    return components(nodes, edges).find((ids) => ids.includes(onQueue.id)) ?? [];
  }
  if (entry.kind === "websocket" && entry.route) {
    const block = nodes.find((n) => n.data.name === "websocket" && n.data.body.kind === "Template" && socketLabel(n.data.params) === entry.route);
    if (!block) return [];
    return components(nodes, edges).find((ids) => ids.includes(block.id)) ?? [];
  }
  if (entry.kind === "tick" && entry.route) {
    const every = nodes.find(
      (n) => n.data.name === "every" && n.data.body.kind === "Template" && `every ${periodText(Number(frozen(n.data.params, "seconds")))}` === entry.route,
    );
    if (!every) return [];
    return components(nodes, edges).find((ids) => ids.includes(every.id)) ?? [];
  }
  // A request no route matched (the server answered 404, "no route for this path") ran nothing
  // on a canvas that has routes: its nodes are not the run's. Only a canvas with no route to match
  // runs as a whole.
  if (entry.kind === "request" && !entry.route && nodes.some((n) => n.data.name === "request" && n.data.body.kind === "Template")) return [];
  if (entry.kind !== "request" || !entry.route) return nodes.map((n) => n.id);
  const [method, path] = [entry.route.slice(0, entry.route.indexOf(" ")), entry.route.slice(entry.route.indexOf(" ") + 1)];
  const req = nodes.find(
    (n) =>
      n.data.name === "request" &&
      n.data.body.kind === "Template" &&
      frozen(n.data.params, "method") === method &&
      frozen(n.data.params, "path") === path,
  );
  if (!req) return [];
  return components(nodes, edges).find((ids) => ids.includes(req.id)) ?? [];
}

// The leaves that ask the host, read once from core (catalog.rs's ASKS_HOST).
let asksHostLeaves: Set<string> | null = null;
const asksHost = () => (asksHostLeaves ??= asksHostPrimitives());

/**
 * Re-run `entry` over the canvas, as core runs it: from the nodes the run's answer and effects
 * come from (and any node nothing consumes), back through what each needs. An ordinary node needs
 * every wired input; a choice (`guard`, `coalesce`) only what core's choice rule says, so a branch
 * not taken isn't run, here as in the run. Sourced leaves take their recorded values; a request
 * node takes the recorded request; every other node is evaluated by `evalNode` on the values its
 * wires bring in (`null` for an unwired or absent input).
 */
/** The output a step that can fail gives its failure on (core's `catalog::FAILED`). */
const FAILED = "failed";

export function replay(
  nodes: ReplayNode[],
  edges: ReplayEdge[],
  entry: ReplayInput,
  evalNode: (node: ReplayNode, inputs: (WValue | null)[]) => (WValue | null)[],
  /** What each `http_request` node was answered in the run (`recordedResponses`). */
  responses: Map<string, WValue> = new Map(),
  /** What each node produced in the run (`nodeOutputs`): used for a node fed a placeholder. */
  produced: Map<string, (WValue | null)[]> = new Map(),
  /** The order the run evaluated its nodes in (`executionOrder`), followed where it applies. */
  executed: string[] = [],
  /** Whether a node reads from outside within itself (a holon holding a clock, a secret, state,
   *  a request…): shown with what the run recorded it produced, as it can't be recomputed. */
  readsOutside: (node: ReplayNode) => boolean = () => false,
  /** The outputs of a holon placed that answer a call made in it (holon-author's `call_outputs`). */
  callsOf: (node: ReplayNode) => string[] = () => [],
): Replay {
  const ids = new Set(runGroup(nodes, edges, entry));
  const group = nodes.filter((n) => ids.has(n.id));
  const byId = new Map(group.map((n) => [n.id, n]));
  const wires = edges.filter((e) => ids.has(e.source) && ids.has(e.target));
  const traces = new Map<string, NodeTrace>();
  const order: string[] = [];
  const notRun = new Map<string, string | null>();

  // A cycle can't be deployed; if a canvas has one anyway, nothing runs, as in core.
  const indegree = new Map(group.map((n) => [n.id, 0]));
  for (const e of wires) indegree.set(e.target, (indegree.get(e.target) ?? 0) + 1);
  const ready = group.filter((n) => indegree.get(n.id) === 0).map((n) => n.id);
  let sorted = 0;
  while (ready.length > 0) {
    const id = ready.pop()!;
    sorted++;
    for (const e of wires.filter((w) => w.source === id)) {
      indegree.set(e.target, indegree.get(e.target)! - 1);
      if (indegree.get(e.target) === 0) ready.push(e.target);
    }
  }
  if (sorted < group.length) {
    for (const n of group) notRun.set(n.id, null);
    return { order, traces, notRun };
  }

  // The roots, as the unit the run ran has them: for a request, the respond node, every effect
  // left unwired, and any node nothing consumes; for a whole flow, every node with an output left
  // unwired. Either way, a call (or a list method doing something) tied to a trigger: core makes
  // it when the trigger arrives, whatever reads its answer, even a branch not taken (core's
  // `made_when_tied`, as `default_spec` exposes it). Among them, the one the run evaluated first
  // goes first, then canvas order. A step's `failed` left unwired doesn't make it one: no line
  // reads that failure, and core makes the step only where its value is read (a `gunzip` in the
  // branch of a `?:` not taken, in statement-archive's handler, which the replay ran and the run
  // didn't).
  const wiredOut = (n: ReplayNode, port: string) => wires.some((w) => w.source === n.id && w.sourceHandle === port);
  const tiedCall = (n: ReplayNode) =>
    n.data.body.kind === "Primitive" && wires.some((w) => w.target === n.id && w.targetHandle === "trigger") && madeWhenTied(n.data.name, (frozen(n.data.params, "fn") ?? "") !== "");
  // A request's group keeps a holon's output that answers a call made in it as an effect too
  // (`routes::is_call`): the call is made whatever reads its answer, so core walks to the holon
  // from it. Left out, the replay never walked to such a call, which the run did (and held:
  // intake's `total`, its `reduce` reading `line.price`, once a read of a part can fail).
  const isRoot = (n: ReplayNode) =>
    tiedCall(n) ||
    (entry.kind === "request"
      ? !wires.some((w) => w.source === n.id) ||
        (n.data.name === "respond" && n.data.body.kind === "Template") ||
        n.data.outputs.some((p) => (p.ty === "Effect" || (n.data.body.kind === "Composite" && callsOf(n).includes(p.name))) && !wiredOut(n, p.name))
      : n.data.outputs.length === 0 || n.data.outputs.some((p) => p.name !== FAILED && !wiredOut(n, p.name)));
  const rank = (id: string) => {
    const i = executed.indexOf(id);
    return [i < 0 ? Infinity : i, group.findIndex((n) => n.id === id)];
  };
  const before = (a: string, b: string) => {
    const [ra, ca] = rank(a);
    const [rb, cb] = rank(b);
    return ra !== rb ? ra - rb : ca - cb;
  };
  const roots = group
    .filter(isRoot)
    .map((n) => n.id)
    .sort(before);

  const sourced = new Map(entry.sourced);
  // An absent output can cross the wasm boundary as undefined: absent is null here, always.
  const evaluate = (node: ReplayNode, inputs: (WValue | null)[]) => evalNode(node, inputs).map((o) => o ?? null);
  const incoming = (id: string, port: string) => wires.find((w) => w.target === id && w.targetHandle === port);
  const carried = (w: ReplayEdge) => {
    const at = byId.get(w.source)!.data.outputs.findIndex((p) => p.name === w.sourceHandle);
    return traces.get(w.source)?.outputs[at] ?? null;
  };
  // A waiting point the run is parked at, nothing delivered to it: what it gives isn't there yet
  // (core's `Slot::Pending`), and a node fed it waits too, not run in this round: an ordinary
  // node once it has gathered its inputs, a choice once the input it decides by waits. Read as
  // nothing, it ran what reads it: a read of a part of it fails (stage 3 step 4), and the walk
  // went on past the wait (approval's `paid.method`).
  const parkedAt = new Set(entry.parked ?? []);
  const waiting = new Set<string>();
  const waitsHere = (node: ReplayNode) => {
    const point = frozen(node.data.params, "name") ?? "";
    return node.data.body.kind === "Primitive" && (node.data.name === "await" || node.data.name === "approval") && parkedAt.has(point) && entry.events?.[point] === undefined;
  };
  const fedWaiting = (node: ReplayNode, seen: (WValue | null | undefined)[]) =>
    node.data.inputs.some((port, i) => {
      const wire = incoming(node.id, port.name);
      return seen[i] !== undefined && wire !== undefined && waiting.has(wire.source);
    });
  // Each input as seen so far: undefined while the node feeding it hasn't been evaluated.
  const seenBy = (node: ReplayNode) =>
    node.data.inputs.map((port) => {
      const wire = incoming(node.id, port.name);
      if (!wire) return null;
      return traces.has(wire.source) ? carried(wire) : waiting.has(wire.source) ? null : undefined;
    });

  // `random`'s number from the run's 32 random bytes: their first 53 bits over 2^53, as core's
  // `sourced_value` reads them.
  const randomNumber = (v: WValue | null): WValue | null => {
    if (v?.type !== "Bytes") return null;
    const b = typeof v.value === "string" ? Uint8Array.from(atob(v.value), (c) => c.charCodeAt(0)) : v.value;
    if (b.length < 8) return null;
    const word = (i: number) => ((b[i] << 24) | (b[i + 1] << 16) | (b[i + 2] << 8) | b[i + 3]) >>> 0;
    return { type: "Number", value: (word(0) * 2 ** 21 + (word(4) >>> 11)) / 2 ** 53 };
  };

  // What one node computes once everything it needs has arrived.
  const run = (id: string, node: ReplayNode, inputs: (WValue | null)[]): NodeTrace => {
    const name = node.data.name;
    const primitive = node.data.body.kind === "Primitive";
    const param = (p: string) => frozen(node.data.params, p) ?? "";
    if (primitive && name === "store_read") return { inputs, outputs: [entry.state_before[param("key")] ?? null] };
    if (primitive && name === "clock") return { inputs, outputs: [sourced.get("Clock") ?? null] };
    // A clock's tick: the time it ticked.
    if (node.data.body.kind === "Template" && name === "every") return { inputs, outputs: [sourced.get("Clock") ?? null] };
    // The run's random bytes, as they are, and the number read from them, as core reads it.
    if (primitive && name === "random_bytes") return { inputs, outputs: [sourced.get("Random") ?? null] };
    if (primitive && name === "random") return { inputs, outputs: [randomNumber(sourced.get("Random") ?? null)] };
    // The new file that started the run: its handle, as the log keeps it.
    if (primitive && name === "file_arrival") return { inputs, outputs: [sourced.get(`FileArrival(${JSON.stringify(param("folder"))})`) ?? null] };
    // A file handler's file: its handle, likewise.
    if (node.data.body.kind === "Template" && name === "on_file") return { inputs, outputs: [sourced.get(`FileArrival(${JSON.stringify(param("folder"))})`) ?? null] };
    // The message that started a mail handler's run, as the log keeps it, whole.
    if ((primitive && name === "mail_arrival") || (node.data.body.kind === "Template" && name === "on_mail"))
      return { inputs, outputs: [sourced.get(`MailArrival(${JSON.stringify(param("mail"))})`) ?? null] };
    // The event that started a feed handler's run, as the log keeps it.
    if ((primitive && name === "feed_event") || (node.data.body.kind === "Template" && name === "on_feed"))
      return { inputs, outputs: [sourced.get(`FeedEvent(${JSON.stringify(param("feed"))})`) ?? null] };
    // The message that started a queue handler's run, as the log keeps it.
    if ((primitive && name === "queue_message") || (node.data.body.kind === "Template" && name === "on_queue"))
      return { inputs, outputs: [sourced.get(`QueueMessage(${JSON.stringify(param("queue"))})`) ?? null] };
    // A waiting point answers with the event the log says was delivered, if any: an approval, with
    // the decision.
    if (primitive && (name === "await" || name === "approval")) return { inputs, outputs: [entry.events?.[param("name")] ?? null] };
    // A token is a credential: the log has it redacted, and so does the replay.
    if (primitive && name === "resume_token") return { inputs, outputs: [{ type: "Text", value: `‹token:${param("await")}›` }] };
    // The editor never has a secret's value: a placeholder stands in, as the log shows it.
    if (primitive && name === "secret") {
      // One the run didn't have (none set) gave nothing, as its step says: no placeholder then,
      // or a step it held back would read as run.
      const noted = produced.get(id);
      if (noted && noted.every((o) => o === null)) return { inputs, outputs: [null] };
      const secret = param("name");
      const shown = entry.secrets?.[secret];
      return { inputs, outputs: [{ type: "Text", value: `‹secret:${secret}${shown ? ` ${shown}` : ""}›` }] };
    }
    if (primitive && asksHost().has(name)) {
      // Answered from the record, never the network, the store, the disk or a database: a replay
      // is offline and exact, and shows the collection, folder or table as the run found it,
      // whatever it holds now. Which leaves are core's one list (`catalog::ASKS_HOST`), not one
      // kept here: a list kept here once lacked the database reads, and every run that read a
      // table replayed as though it found nothing. Every output of the leaf, not its first alone:
      // one that can fail has `failed` beside its answer (S2), what the run recorded it gave there
      // (nothing where it was answered); a replay that left it off differed from every run with no
      // answer to compare (a file's, a clock's) that asked a host.
      const noted = produced.get(id);
      return { inputs, outputs: node.data.outputs.map((_, i) => (i === 0 ? (responses.get(id) ?? null) : (noted?.[i] ?? null))) };
    }
    // A route's request, or a websocket block's record, as the log keeps it.
    if ((name === "request" || name === "websocket") && node.data.body.kind === "Template") {
      const fed = [entry.request];
      return { inputs: fed, outputs: evaluate(node, fed) };
    }
    // An action's: what was sent, as the log keeps it.
    if (name === "action" && node.data.body.kind === "Template") return { inputs: [entry.request], outputs: [entry.request ?? null] };
    // A step core holds back (its tie didn't arrive, or an input it needs) isn't run, so it gives
    // nothing: a step that can fail, not reached, gives no failure either (S2: a route's lines
    // past it read that failure, and would be held where the run went on).
    const ports = node.data.inputs.map((p) => p.name);
    const wired = ports.map((p) => wires.some((w) => w.target === id && w.targetHandle === p));
    if (heldStep(primitive ? name : "", ports, wired, inputs.map((v) => v !== null))) return { inputs, outputs: node.data.outputs.map(() => null) };
    if (inputs.some(hasPlaceholder) || readsOutside(node)) {
      // Fed a secret or token the log doesn't hold, or reading from outside within itself: what
      // the run recorded, if it did.
      const recorded = produced.get(id);
      return recorded ? { inputs, outputs: recorded, recorded: true } : { inputs, outputs: evaluate(node, inputs), placeholder: true };
    }
    return { inputs, outputs: evaluate(node, inputs) };
  };

  // Depth first from the roots, with an explicit stack, as core walks: a node runs once what it
  // needs is evaluated; until then, the node feeding what it needs next is pushed.
  const stack = [...roots].reverse();
  while (stack.length > 0) {
    const id = stack[stack.length - 1];
    if (traces.has(id) || waiting.has(id)) {
      stack.pop();
      continue;
    }
    const node = byId.get(id)!;
    const seen = seenBy(node);
    const choice = node.data.body.kind === "Primitive" ? choiceNext(node.data.name, seen) : null;
    if (choice && fedWaiting(node, seen)) {
      stack.pop();
      waiting.add(id);
      continue;
    }
    const need = choice ? ("need" in choice ? choice.need : -1) : seen.findIndex((v) => v === undefined);
    if (need >= 0) {
      stack.push(incoming(id, node.data.inputs[need].name)!.source);
      continue;
    }
    stack.pop();
    if (fedWaiting(node, seen)) {
      waiting.add(id);
      continue;
    }
    order.push(id);
    const inputs = seen.map((v) => v ?? null);
    traces.set(id, choice && "done" in choice ? { inputs, outputs: [choice.done] } : run(id, node, inputs));
    // The waiting point itself is reached: it asked, and was told "not yet".
    if (waitsHere(node)) waiting.add(id);
  }

  // A node not run was skipped by the first choice on its way to the roots: the nearest node
  // downstream that ran (only a choice runs without everything it is fed).
  for (const n of group) {
    if (traces.has(n.id)) continue;
    const visited = new Set([n.id]);
    const queue = [n.id];
    let by: string | null = null;
    while (queue.length > 0 && by === null) {
      const at = queue.shift()!;
      for (const w of wires.filter((x) => x.source === at)) {
        if (traces.has(w.target)) {
          by = w.target;
          break;
        }
        if (!visited.has(w.target)) {
          visited.add(w.target);
          queue.push(w.target);
        }
      }
    }
    notRun.set(n.id, by);
  }

  // A node walked to and held back, by core's one rule on what reached it: the run noted it as a
  // step (so it stays in `order`, which `sameNodesRan` holds to the run's timeline) and didn't run
  // it, so it is not run here too.
  const held = new Map<string, "trigger" | "input">();
  for (const id of order) {
    const n = byId.get(id)!;
    const given = traces.get(id)!.inputs;
    const ports = n.data.inputs.map((p) => p.name);
    const wired = ports.map((p) => wires.some((w) => w.target === id && w.targetHandle === p));
    const arrived = ports.map((_, i) => (given[i] ?? null) !== null);
    if (!heldStep(n.data.body.kind === "Primitive" ? n.data.name : "", ports, wired, arrived)) continue;
    held.set(id, ports.some((p, i) => p === "trigger" && !(wired[i] && arrived[i])) ? "trigger" : "input");
    notRun.set(id, null);
  }
  const waits = new Set([...waiting].filter((id) => !traces.has(id)));
  for (const id of waits) notRun.set(id, null);
  return { order, traces, notRun, held, waiting: waits };
}

/** Why a node didn't run, in a line: the choice that skipped it (`by`, from `notRun`), in its
 *  own terms. */
export function whyNotRun(nodes: ReplayNode[], by: string | null, held?: "trigger" | "input", waiting?: boolean): string {
  // Waiting on a waiting point the run is parked at: run once its event comes.
  if (waiting) return "not run yet: the run waits before it";
  // Held back (core's `held`): nothing tied it to a line that ran, or an input it needs is missing.
  if (held === "trigger") return "not run: the run didn't reach it";
  if (held === "input") return "not run: an input it needs didn't arrive";
  const choice = by === null ? undefined : nodes.find((n) => n.id === by);
  if (!choice) return "not run: nothing the run needed uses it";
  switch (choice.data.name) {
    case "guard":
      return "not run: the guard after it didn't take this branch";
    case "coalesce":
      return "not run: the coalesce after it already had a value";
    default:
      return `not run: the ${choice.data.name} after it didn't need it`;
  }
}

/** Whether the replay ran the nodes the run ran, where the run's timeline (its final round) says.
 *  `null` when it can't tell: no timeline, a run that waited (what waits on an event isn't run,
 *  but a replay has nothing to wait for), or one logged before choices were lazy (its timeline
 *  lists every node, taken or not). */
/** What a run gave, as a verdict reads it: its kind, the route or action it ran, what it answered
 *  (nothing, until it answers) and the waiting points it is parked at. */
export type VerdictRun = { kind: string; route: string | null; outputs: (WValue | null)[]; parked?: string[] | null };

/**
 * Whether a replay reproduces the run: true, false, or null when nothing tells. One rule for every
 * kind of run, read from what its record holds, never from its kind: a list of kinds left a mail's,
 * a feed's, a queue's, a WebSocket block's and a resumed part's runs never judged (R159).
 *
 * - A run that answered, not waiting, where the replay reaches a `respond` (a request's, an
 *   action's with one): the respond gives the same answer.
 * - Any other run: each node it ran gives what its log says. A run parked at a waiting point (an
 *   `await`, an approval) hasn't answered: the replay goes on past the waiting point, which nobody
 *   has decided and so gives nothing, down to a respond the run never reached, which falls back to
 *   its `missing` answer (404 "not found"); held to the answer, every waiting run read as
 *   different. So with a clock's tick, a file's, a mail's, a feed's or a queue's run, an action
 *   that only writes.
 * - Null when neither tells: no answer to hold the replay to, and no node of the run's record that
 *   the replay ran.
 *
 * And it differs whenever it ran other nodes than the run did (`ranSame`, from `sameNodesRan`).
 */
export function replayVerdict(entry: VerdictRun, run: Pick<Replay, "order" | "traces">, nodes: ReplayNode[], recorded: Map<string, (WValue | null)[]>, ranSame: boolean | null): boolean | null {
  if (ranSame === false) return false;
  const respond = run.order.find((id) => {
    const n = nodes.find((x) => x.id === id);
    return n?.data.name === "respond" && n.data.body.kind === "Template";
  });
  const waiting = (entry.parked?.length ?? 0) > 0;
  if (!waiting && respond && entry.outputs.length > 0) {
    // Compared whatever order a record's keys come in: an effect the answer carries (a
    // subscription's) is written by the log `payload` first, by the wasm `sink` first.
    return valueKey(run.traces.get(respond)?.outputs[0] ?? null) === valueKey(entry.outputs[0]);
  }
  const ran = [...recorded].filter(([id]) => run.traces.has(id));
  return ran.length > 0 ? ran.every(([id, outputs]) => valueKey(run.traces.get(id)!.outputs) === valueKey(outputs)) : null;
}

/** A value as compared with what a run recorded: whatever order a record's keys come in, and bytes
 *  as the log writes them (padded base64), where the wasm gives a `Uint8Array`: a run whose step
 *  gave bytes (file-checksums' slice of a file's head) read as differing from itself. */
function valueKey(v: unknown): string {
  const plain = (x: unknown): unknown => {
    if (Array.isArray(x)) return x.map(plain);
    if (x === null || typeof x !== "object") return x;
    const o = x as Record<string, unknown>;
    if (o.type === "Bytes" && o.value instanceof Uint8Array) {
      let s = "";
      for (const b of o.value) s += String.fromCharCode(b);
      return { type: "Bytes", value: btoa(s) };
    }
    return Object.fromEntries(Object.entries(o).map(([k, y]) => [k, plain(y)]));
  };
  return stable(plain(v));
}

/** What the Record tab says of a replay's verdict. Without one, which of its two reasons it is:
 *  the run is on a version whose canvas isn't shown (its replay would be another flow's), or its
 *  record holds nothing to hold the replay to (no answer, no step the replay ran). */
export function verdictSays(verdict: boolean | null, otherVersion: boolean): string {
  if (otherVersion) return "not checked: the canvas does not show the version of the flow that ran";
  if (verdict === null) return "not checked: its record holds nothing to compare the replay with";
  return verdict ? "✓ the run gives what its record says" : "✗ the run gives something other than its record says";
}

export function sameNodesRan(group: string[], run: Replay, timings: Map<string, unknown>, waited: boolean): boolean | null {
  if (timings.size === 0 || waited) return null;
  // A node held back is noted as a step and walked to by the replay too: it tells nothing here.
  if ([...run.notRun.keys()].some((id) => !run.held?.has(id)) && group.every((id) => timings.has(id))) return null;
  const ran = new Set(run.order);
  return group.every((id) => ran.has(id) === timings.has(id));
}

// ── Why a run failed ──────────────────────────────────────────────────────────────────────────
// A value that never arrives is how a flow fails: a node gets everything it was wired and still
// produces nothing (a field the record doesn't have, a signature that doesn't verify), and every
// node after it is starved of that value, down to the answer (a `respond` falling back to its
// `missing` status) or the effect that never happens. The diagnosis finds that node, the origin,
// says why in its own terms, and marks the path the absence took.

/** Whether a node starved of an input still gave something (a `respond` falling back to its
 *  `missing` answer): it ran. One that gave nothing didn't run. */
export const fellBack = (outputs: (WValue | null)[]) => outputs.some((o) => o !== null);

/** Whether a wire is drawn as the failure: one out of a node where it started, on its way. The
 *  wires further on, between nodes that never ran, carried nothing and are drawn so, faint: the
 *  failure is the node that started it, not everything after it. */
export function failureWire(d: Pick<Diagnosis, "origins" | "path">, w: ReplayEdge): boolean {
  return d.origins.includes(w.source) && d.path.has(wireKey(w));
}

/** A wire, as one key: which output feeds which input. */
export const wireKey = (w: ReplayEdge) => `${w.source}:${w.sourceHandle ?? ""}→${w.target}:${w.targetHandle ?? ""}`;

/** A node's part in a failed run. `origin`: it got all its inputs and produced nothing (or its
 *  outbound call failed): where the failure starts. `starved`: an input never arrived, so it
 *  didn't run, or fell back (a `respond`'s `missing` status). `held`, in any run: an effect it
 *  would have made and didn't, as the server noted it (`heldEffects`), which says why in place of
 *  `starved`'s working out. */
export type Issue = { role: "origin" | "starved" | "held"; reason: string };

export type Diagnosis = {
  /** Whether the run failed (an error, a status of 400 or more): else it is here for the
   *  effects it held. */
  failed: boolean;
  /** What went wrong, in a line: the answer, or the run's error. */
  summary: string;
  /** The origins, in evaluation order. */
  origins: string[];
  issues: Map<string, Issue>;
  /** The wires the failure travelled along (`wireKey`), from each origin downstream. */
  path: Set<string>;
  /** The effects the run held and didn't make, as the server noted them: those on a node also
   *  in `issues`, as `held`; those with none to stand at (refused, withheld) only here. */
  held: Held[];
};

const keysOf = (v: WValue | null) => (v?.type === "Record" ? v.value.map(([k]) => k) : null);
const textOf = (v: WValue | null) => (v?.type === "Text" ? v.value : null);
const fieldOf = (v: WValue | null, key: string) => (v?.type === "Record" ? (v.value.find(([k]) => k === key)?.[1] ?? null) : null);
const listOf = (keys: string[]) => (keys.length === 0 ? "nothing" : keys.slice(0, 8).join(", ") + (keys.length > 8 ? ", …" : ""));

/** Why `node` produced nothing from the inputs it got, as precisely as its kind allows. */
function whyNothing(node: ReplayNode, trace: NodeTrace, empty: string[]): string {
  const p = (name: string) => frozen(node.data.params, name);
  const [a, b] = trace.inputs;
  switch (node.data.name) {
    case "field": {
      const keys = keysOf(a);
      return keys ? `no field "${p("name")}" (it has ${listOf(keys)})` : "its input isn't a record";
    }
    case "lookup": {
      const keys = keysOf(a);
      return keys ? `no key "${textOf(b) ?? "?"}" (it has ${listOf(keys)})` : "its input isn't a record";
    }
    case "collection_get":
      return `no item "${textOf(a) ?? "?"}" in the collection "${p("collection")}"`;
    case "file_read":
    case "file_handle":
    case "file_lines":
    case "file_slice":
      return `no file "${textOf(a) ?? "?"}" in the folder "${p("folder")}"`;
    case "find":
    case "find_last":
      return "its function answered true for no item";
    case "at":
      return "no item at that index, or half of an emoji in a text";
    case "with_item":
      return "no item at that index";
    case "slice":
      return "a position it can't use, or the piece would cut an emoji in half";
    case "text_at":
      return "that index is half of an emoji";
    case "code_at":
      return "no character at that index";
    case "from_codes":
      return "a number isn't a character's, or half of an emoji is left alone";
    case "split":
      return "an empty separator can't cut a text with an emoji";
    case "pad":
      return "the fill would be cut through an emoji, or the text would be too long";
    case "repeat":
      return "the count is negative, or the text would be too long";
    case "replace":
      return "the result would cut an emoji in half, or be too long";
    case "uri_decode":
      return "an escape isn't %XX, or isn't valid UTF-8";
    case "base64":
      return "its text isn't base64, or a character is past U+00FF (latin1)";
    case "get":
      return "no item at that index";
    case "head":
    case "tail":
      return "the list is empty";
    case "guard":
      return "its condition was false";
    case "json_parse":
      return "its text isn't valid JSON";
    case "date_part":
    case "date_set":
    case "date_text":
    case "date_utc":
    case "date_add":
      return "the date is out of range (±8.64e15 ms), or isn't one, or its offset isn't +HH:mm, Z or minutes";
    case "business_day_add":
    case "business_days_between":
    case "is_business_day":
      return "a date isn't YYYY-MM-DD or a time value, a holiday isn't a date, or the count is past 100,000";
    case "date_parse":
      return "its text isn't a date in JavaScript's format, with Z or an offset after a time";
    case "from_entries":
      return "an entry isn't a [key, value] pair with a text key";
    case "decimal_add":
    case "decimal_sub":
    case "decimal_mul":
    case "decimal_sum":
    case "decimal_compare":
      return "an input isn't a decimal (a sign, digits, a point), or the result is past 1,000 digits";
    case "decimal_div":
      return "it divides by zero, its scale isn't a whole number from 0 to 1,000, or an input isn't a decimal";
    case "decimal_round":
      return "its scale isn't a whole number from 0 to 1,000, or its input isn't a decimal";
    case "csv_parse":
      return "the CSV is malformed: a quote that never closes, a row with more or fewer fields than the header, or a column named twice";
    case "csv_format":
      return "a field isn't a text, a number or a Boolean, or the rows aren't records with columns given (lists without)";
    case "xml_parse":
      return "the XML isn't well-formed (a tag that doesn't close, an entity other than the five, an attribute given twice), or it has a DOCTYPE";
    case "xml_format":
      return "a name isn't an XML name, a text holds a character XML can't, or an item isn't an element, a text, a number or a Boolean";
    case "xml_find":
    case "xml_text":
    case "xml_attribute":
      return "its input isn't an element (a list starting with a name), a path step isn't a name or *, or nothing matched";
    case "gzip":
      return "its input isn't a text or bytes";
    case "gunzip":
      return "its bytes aren't a whole gzip (a checksum or a length that doesn't match, bytes after it), or they inflate past 64 MiB";
    case "zip":
      return "a file isn't a text or bytes, a name is empty, ends with / or would land outside its folder (a leading /, a \\, a .. part), or there are more than 10,000";
    case "unzip":
      return "its bytes aren't a whole zip, a file is encrypted, zip64 or compressed other than by deflate, a name is given twice or lands outside its folder, or it inflates past 64 MiB or 10,000 files";
    case "jwt_verify":
      return "the token didn't verify with its key (a signature, an algorithm the key doesn't allow, alg none, crit), or its claims don't hold at now: exp passed or missing, nbf ahead, another issuer or audience";
    case "jwt_decode":
      return "its token isn't three base64url parts whose header and payload are JSON objects";
    case "pgp_encrypt":
      return "no key has an encryption key valid at now (not a version 4 RSA or Curve25519 public key, expired, revoked, a subkey its primary didn't bind), or random has fewer than 32 bytes";
    case "pgp_verify":
      return "no signature verified with a key that could sign when it was made (another key, expired or revoked, a signing subkey without its back-signature), it was made after now or has expired, or it is over SHA-1";
    case "pgp_key":
      return "its input isn't one public key (several, a secret key, not OpenPGP), or no self-signature holds for it";
    case "group_by":
      return "its function answered a key that isn't a text";
    case "divide":
      return "division by zero";
    case "stripe_verify":
      return trace.outputs[1]?.type === "Boolean"
        ? "the signature or its timestamp didn't verify"
        : "no stripe-signature header, or one it can't read";
    case "respond":
      return "nothing to answer with";
    case "request":
      // Its json is the one output a request it answers can leave empty: the body isn't JSON.
      return empty.length === 1 && empty[0] === "json" ? "the request's body isn't valid JSON" : `it gave no ${empty.join(", ")}`;
    default:
      return "it got its inputs but produced nothing (a value of the wrong kind, or one it can't use)";
  }
}

/** Why an outbound call's answer counts as a failure, if it does. */
function whyFailed(response: WValue | null): string | null {
  // A call to another flow's action answers `{answer, run}`, or `{error, message}` when it didn't run.
  const failed = textOf(fieldOf(response, "error"));
  if (failed && fieldOf(response, "status") === null) {
    const message = textOf(fieldOf(response, "message"));
    return `the call failed: ${failed}${message ? ` (${message})` : ""}`;
  }
  const status = fieldOf(response, "status");
  if (status?.type !== "Number") return null;
  if (status.value === 0) {
    const error = textOf(fieldOf(response, "error")) ?? "failed";
    const message = textOf(fieldOf(response, "message"));
    return `the request failed: ${error}${message ? ` (${message})` : ""}`;
  }
  return status.value >= 400 ? `the other side answered ${status.value}` : null;
}

/**
 * Why `entry` failed, traced over its replay, and the effects it held and didn't make (`held`,
 * `heldEffects`'): `null` when it didn't fail (no error, a status under 400) and held none. Every
 * node that got all its wired inputs and still left a wired output empty, or whose outbound call
 * failed, is an origin; every node missing a wired input is starved; the path runs from each
 * origin along the wires that carried nothing (and the origin's own wires out). A held effect's
 * node says the server's note, not a starved node's working out.
 */
export function diagnose(
  nodes: ReplayNode[],
  edges: ReplayEdge[],
  entry: { status: number | null; error: string | null },
  run: Replay,
  held: Held[] = [],
): Diagnosis | null {
  const failed = entry.error !== null || (entry.status !== null && entry.status >= 400);
  const noted = (issues: Map<string, Issue>) => {
    for (const h of held) {
      if (h.id !== null && issues.get(h.id)?.role !== "origin") issues.set(h.id, { role: "held", reason: `not made: ${h.reason}` });
    }
    return issues;
  };
  if (!failed) {
    if (held.length === 0) return null;
    // An action's run (or a clock's, a resumed part) has no answer to say: only what it held.
    const notMade = `${held.length === 1 ? "an effect" : `${held.length} effects`} not made`;
    const summary = entry.status === null ? notMade : `answered ${entry.status}; ${notMade}`;
    return { failed, summary, origins: [], issues: noted(new Map()), path: new Set(), held };
  }
  const inRun = new Set(run.order);
  const wires = edges.filter((w) => inRun.has(w.source) && inRun.has(w.target));
  const node = (id: string) => nodes.find((n) => n.id === id)!;
  const carried = (w: ReplayEdge) => {
    const from = node(w.source);
    const at = from.data.outputs.findIndex((p) => p.name === w.sourceHandle);
    return run.traces.get(w.source)?.outputs[at] ?? null;
  };

  const issues = new Map<string, Issue>();
  const origins: string[] = [];
  for (const id of run.order) {
    const n = node(id);
    const trace = run.traces.get(id);
    if (!trace) continue;
    const fedBy = wires.filter((w) => w.target === id);
    const missing = fedBy.filter((w) => carried(w) === null);
    if (missing.length > 0) {
      const from = missing.map((w) => `${w.targetHandle} (from ${node(w.source).data.name})`).join(", ");
      issues.set(id, { role: "starved", reason: `${fellBack(trace.outputs) ? "fell back: " : "didn't run: "}${from} never arrived` });
      continue;
    }
    if ((n.data.name === "http_request" || n.data.name === "http_upload" || n.data.name === "http_stream" || n.data.name === "flow_call" || n.data.name === "flow_start") && n.data.body.kind === "Primitive") {
      const why = whyFailed(trace.outputs[0] ?? null);
      if (why) {
        issues.set(id, { role: "origin", reason: why });
        origins.push(id);
        continue;
      }
    }
    const feeds = wires.filter((w) => w.source === id);
    const empty = feeds.filter((w) => carried(w) === null);
    if (empty.length > 0) {
      issues.set(id, { role: "origin", reason: whyNothing(n, trace, [...new Set(empty.map((w) => w.sourceHandle ?? ""))]) });
      origins.push(id);
    }
  }

  // The path: from each origin, its own wires out, then every wire that carried nothing.
  const path = new Set<string>();
  const reached = new Set(origins);
  const queue = [...origins];
  while (queue.length > 0) {
    const id = queue.shift()!;
    for (const w of wires.filter((x) => x.source === id)) {
      if (!origins.includes(id) && carried(w) !== null) continue;
      path.add(wireKey(w));
      if (!reached.has(w.target)) {
        reached.add(w.target);
        queue.push(w.target);
      }
    }
  }
  // Starved nodes the absence never reached from an origin (fed by an unwired, absent input) keep
  // their mark but stay off the path.
  const summary = entry.error ? `the run failed: ${entry.error}` : `answered ${entry.status}`;
  return { failed, summary, origins, issues: noted(issues), path, held };
}
