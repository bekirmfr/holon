// Typed facade over the holon-wasm bridge.
//
// These TypeScript types mirror the Rust serde types in `crates/holon-wasm/src/lib.rs` EXACTLY.
// They are discriminated unions, so the compiler checks them the same way the Rust side matches
// exhaustively — the whole reason the editor is TypeScript and not plain JS. The wasm-pack-generated
// `.d.ts` types `build_preimage`/`eval` as `any` (they cross a JsValue boundary), so this file is
// where that boundary becomes typed.
//
// The `wasm/` package is generated — never edit it. Rebuild it whenever the Rust bridge changes:
//   cd crates/holon-wasm && wasm-pack build --target web --out-dir ../../editor/wasm

import init, {
  Evaluator,
  build_preimage,
  describe_item,
  describe_item_sending,
  manifest_items,
  manifest_trigger,
  permission_kind,
  reads_from_outside,
  choice_next,
  primitive_catalog,
  primitive_docs,
  variadic_primitives,
  passes_extra_primitives,
  asks_host_primitives,
  made_when_tied,
  held_step,
  always_tainted,
  is_taint_key,
  deployment_says,
  deployment_floor,
  agents_changed,
  asks_grouped,
  settings_hold,
  limit_label,
  limit_changed,
  limit_shown,
  family_params,
  compatible as wasm_compatible,
} from "../wasm/holon_wasm.js";

export { Evaluator };

/**
 * A wire type. Mirrors `core::Type` (as `WType`) — now recursive (P1.3.2 editor inch): `List`,
 * `Product`, and `Sum` carry their element type(s). This mirrors serde's own DEFAULT shape for a
 * mixed Rust enum (no `#[serde(tag=...)]` on the Rust side): a nullary variant crosses as a bare
 * string (`"Number"`), a variant carrying data crosses as a single-key object
 * (`{ List: "Number" }`, `{ Product: ["Number", "Text"] }`, `{ Sum: [T, { Product: [] }] }` for
 * `Option<T>`). Every scalar-only comparison in the editor (`ty === "Number"`, the `const`-type
 * dropdown, …) keeps working unchanged — only the three composed shapes changed, from a bare tag
 * to a tagged object, because they're the only variants that now carry a payload.
 */
export type WType =
  | "Number"
  | "Boolean"
  | "Text"
  | "Effect"
  | "Any"
  | "Record"
  | "Bytes"
  | { List: WType }
  | { Product: WType[] }
  | { Sum: WType[] };

/** A parameter: a frozen value, or an open hole filled at instantiate time. Mirrors `core::Param`. */
export type WParam =
  | { kind: "Frozen"; name: string; value: string }
  | { kind: "Open"; name: string; bind: string };

/** A named, typed interface port. Mirrors `core::Port`. */
export type WPort = { name: string; ty: WType };

/**
 * An internal wire of a composite, addressed by child *index*. `from_child`/`to_child` === 4294967295
 * (u32::MAX, {@link BOUNDARY}) is the composite's own interface. Mirrors `core::Edge`.
 */
export type WEdge = { from_child: number; from_port: number; to_child: number; to_port: number };

/** What a unit is: a named primitive, a composite of children (hex hashes) wired together, or a
 *  WebAssembly module (its binary, as hex): code with ports and no inside. */
export type WBody =
  | { kind: "Primitive"; name: string }
  | { kind: "Composite"; children: string[]; edges: WEdge[] }
  | { kind: "Module"; bytes: string };

/** A module unit as a flow document carries it (holon-author's modules.rs): by engine and params,
 *  rebuilt from the engine bytes the bundle has and checked against `hash`, never by its preimage
 *  (the js engine's is 3.2 MB). */
export type ModuleEntry = { hash: string; engine: string; params: WParam[] };

/** A complete unit. `params`/`inputs`/`outputs` may be omitted (default empty). */
export type WUnit = {
  body: WBody;
  params?: WParam[];
  inputs?: WPort[];
  outputs?: WPort[];
};

/**
 * A structural validation failure. Mirrors `core::ValidationError` via the bridge's
 * `WValidationError`. Every variant carries a `message` (core's own wording — one decider,
 * not a second copy hand-maintained here) plus the structured fields the editor needs to
 * find the actual node(s) at fault: `child`/`edge` indices the editor already has local
 * data for (it built the `children`/`edges` arrays it sent to `project`), so it resolves
 * them back to a specific placed node without core needing to know anything about the
 * canvas. `src`/`dst` on `TypeMismatch` cross as real `WType`s, not text, so they render
 * with the same `typeLabel` every other type in the editor uses.
 */
export type WValidationError =
  | { kind: "ChildOutOfRange"; edge: number; child: number; message: string }
  | { kind: "UnresolvedChild"; child: number; message: string }
  | { kind: "OutputPortOutOfRange"; edge: number; child: number; port: number; message: string }
  | { kind: "InputPortOutOfRange"; edge: number; child: number; port: number; message: string }
  | { kind: "BoundaryInputOutOfRange"; edge: number; port: number; message: string }
  | { kind: "BoundaryOutputOutOfRange"; edge: number; port: number; message: string }
  | { kind: "DuplicateInputEdge"; to_child: number; to_port: number; message: string }
  | { kind: "Cycle"; message: string }
  | { kind: "TypeMismatch"; edge: number; src: WType; dst: WType; message: string }
  | { kind: "Module"; message: string }
  | { kind: "FamilyParam"; leaf: string; param: string; value: string | null; message: string }
  | { kind: "UnknownLeaf"; leaf: string; message: string }
  | { kind: "LeafPorts"; leaf: string; message: string }
  | { kind: "Untied"; child: number; message: string };

/** A promotion choice: which inner (child, port) input becomes a boundary input, and what
 *  it's named. Mirrors `core::Promote`. */
export type WPromote = { child: number; port: number; name: string };

/** An exposure choice: which inner (child, port) output becomes a boundary output, and what
 *  it's named. Mirrors `core::Expose`. */
export type WExpose = { child: number; port: number; name: string };

/**
 * The canonical encapsulation proposal. Mirrors `core::EncapSpec` via the bridge's
 * `WEncapSpec` (P4.3, fork 3). Returned by {@link Evaluator.propose_encapsulation} — core's
 * `default_spec`, crossed intact — for a person to review before freezing. Editing `expose`
 * (dropping entries) excludes those outputs from the final composite's interface when the
 * edited spec is passed to {@link Evaluator.freeze_encapsulation}. `promote` isn't editable
 * yet in this editor: no UI exists to rename or reorder promoted inputs either, so exposing
 * more editing power on outputs than inputs currently have would be asymmetric for no reason.
 */
export type WEncapSpec = { promote: WPromote[]; expose: WExpose[] };

/**
 * An encapsulation failure — mirrors `core::EncapError` via `WEncapError`. Thrown by
 * {@link Evaluator.project} (as the structured object itself, not wrapped in a generic
 * `Error`) so the editor can highlight the actual offending node(s) instead of just
 * displaying text.
 *
 * No `AmbiguousDefaultOutput` (P4.3, fork 2): `default_spec` now proposes every free output
 * automatically instead of erroring when there's more than one, so that variant is gone —
 * dead code removed on the Rust side, not just unused here.
 */
export type WEncapError =
  | { kind: "UnresolvedChild"; child: number; message: string }
  | { kind: "PromoteChildOutOfRange"; child: number; message: string }
  | { kind: "PromotePortOutOfRange"; child: number; port: number; message: string }
  | { kind: "PromoteAlreadyBound"; child: number; port: number; message: string }
  | { kind: "DuplicatePromotion"; child: number; port: number; message: string }
  | { kind: "ExposeChildOutOfRange"; child: number; message: string }
  | { kind: "ExposePortInvalid"; child: number; port: number; message: string }
  | { kind: "Invalid"; errors: WValidationError[]; message: string };

/** A runtime value crossing the boundary. Mirrors `core::Value` (as `WValue`). `Sum` mirrors
 *  `Value::Sum { arm, payload }` — `arm` says which alternative was taken, `payload` is its value;
 *  the untaken alternatives aren't carried (a tagged choice, not a tuple — see `Type::Sum`/`WType`'s
 *  `Sum` case, the type-level sibling of this). */
export type WValue =
  | { type: "Number"; value: number }
  | { type: "Boolean"; value: boolean }
  | { type: "Text"; value: string }
  | { type: "List"; value: WValue[] }
  | { type: "Effect"; value: { sink: string; payload: WValue } }
  | { type: "Sum"; value: { arm: number; payload: WValue } }
  /** Fields as `[key, value]` pairs in key order (a JS `Map` would not cross serde-wasm-bindgen as
   *  a plain object). */
  | { type: "Record"; value: [string, WValue][] }
  /** Bytes: a `Uint8Array` across the wasm bridge, padded base64 in the server's JSON (`SValue`);
   *  `bytesOf` (diagnostics.ts) reads either. */
  | { type: "Bytes"; value: Uint8Array | string };

/** A category of effect a leaf may touch, outside its inputs. Mirrors `core::Capability` via
 *  the bridge's `WCapability` (P4.4.1, keyed as of the keyed-state-capability inch). Every
 *  variant crosses as a bare string (`"Clock"`) via serde's default external tagging, except
 *  `StateRead`/`StateWrite`, which now carry their state key and cross as a single-key object
 *  (`{"StateRead": "var1"}`) — the identical convention {@link WType}'s own nullary-vs-payload
 *  variants already use, needing no extra parsing here beyond the type itself. This was stale
 *  until now (still the old bare-string shape) even though the Rust side changed earlier —
 *  caught only when this file was actually read again for the deploy-UI work, not by anything
 *  that had been exercising it: nothing in the editor called `Evaluator.capabilities()` on a
 *  state-bearing unit before now. (`capabilityAcknowledgeName`, the function that formats one
 *  of these for the deploy UI, lives in `./diagnostics` instead of here — the same reason
 *  `boundaryLabels`/etc. do: this file has a top-level *value* import of the wasm package, so
 *  even a single pure function living here would drag that in for anything that imports it,
 *  tests included.)*/
export type WCapability =
  | "Clock"
  | "NetworkIngress"
  | { FileRead: string }
  | { FileArrival: string }
  | { MailArrival: string }
  | { Action: string }
  | { WebSocket: string }
  | "SecretAccess"
  | { SecretRead: string }
  | { Await: string }
  | { Approval: string }
  | "Random"
  | { StateRead: string }
  | { StateWrite: string }
  | { CollectionRead: string }
  | { CollectionWrite: string }
  | "NetworkEgress"
  | { HttpRequest: string }
  | { RunsAction: string }
  | { FileWrite: string }
  | { DbRead: string }
  | { DbWrite: string }
  | { ChannelSend: string }
  | { Log: string }
  | { ChannelRead: string }
  | { MailSend: string }
  | { SecretAnswer: string }
  | { FileServe: string }
  | "Spawn";

/** The coarse effect bucket a unit belongs to. Mirrors `core::Kind` via the bridge's `WKind` —
 *  the fixed projection of {@link WCapability} above, never computed in TypeScript (one
 *  decider): `Evaluator.effects_of` crosses this directly rather than the editor deriving it
 *  from a capability list itself. */
export type WKind = "Pure" | "Driver" | "State" | "Sink";

/** The composite's own boundary index (u32::MAX) — its inputs feed children; one child feeds out. */
export const BOUNDARY = 4294967295;

let ready: Promise<void> | null = null;

/** Load the wasm module once. Safe to call repeatedly; the actual init runs a single time. */
export function ensureReady(): Promise<void> {
  if (ready === null) {
    ready = init().then(() => undefined);
  }
  return ready;
}

/** Compile a unit to its canonical preimage bytes through the ONE core encoder. */
export function buildPreimage(unit: WUnit): Uint8Array {
  return build_preimage(unit);
}

/**
 * The authoritative interface of every genesis primitive (§13a), straight from core — the source the
 * palette is derived from, never a hand-written copy (I1). Call after {@link ensureReady}.
 */
export function primitiveCatalog(): WUnit[] {
  return primitive_catalog() as WUnit[];
}

/**
 * What each genesis primitive does, by name, straight from core (`describe`): the text the editor
 * shows on a node and in the palette, never a TS copy. Call after {@link ensureReady}.
 */
export function primitiveDocs(): Map<string, string> {
  // The bridge hands a Rust map over as a JS Map.
  const docs = primitive_docs() as Map<string, string> | Record<string, string>;
  return docs instanceof Map ? new Map(docs) : new Map(Object.entries(docs));
}

/**
 * The genesis primitive names whose *placed* port count the editor may grow past the catalog's
 * declared default — core's 4th catalog fact (`catalog::VARIADIC`), derived from whether each
 * leaf's `compute` genuinely tolerates any input count. A `Set` (not an array) since the only
 * use is membership testing — `variadicPrimitives().has(name)`. Call after {@link ensureReady}.
 */
export function variadicPrimitives(): Set<string> {
  return new Set(variadic_primitives() as string[]);
}

/**
 * The variadic leaves whose extra inputs are any type, passed to their function after the item
 * (`map`, `fold`: core's `catalog::PASSES_EXTRA`), not more of the same port. Call after
 * {@link ensureReady}.
 */
export function passesExtraPrimitives(): Set<string> {
  return new Set(passes_extra_primitives() as string[]);
}

/**
 * The leaves that ask the host (core's `catalog::ASKS_HOST`): an outbound call, a call to another
 * flow, a waiting point, and every collection, file and database read. A replay answers each from
 * the run's record. Call after {@link ensureReady}.
 */
export function asksHostPrimitives(): Set<string> {
  return new Set(asks_host_primitives() as string[]);
}

/**
 * Whether leaf `name`, tied to a trigger, is made when the trigger arrives, whatever reads its
 * answer (core's `made_when_tied`: a call, or a list method whose function does something). The
 * run starts from such a leaf, so a replay does too. Call after {@link ensureReady}.
 */
export function madeWhenTied(name: string, reviver = false): boolean {
  return made_when_tied(name, reviver);
}

/**
 * Whether a step is held back, so the run didn't run it (core's `held`, the one rule): its
 * trigger left unwired, or it is a leaf that holds back (one that does something, or has optional
 * ports) and an input wired to it didn't arrive. `leaf` is its primitive's name ("" for any other
 * node); `ports` its inputs' names; `wired` and `arrived` one per port. Call after
 * {@link ensureReady}.
 */
export function heldStep(leaf: string, ports: string[], wired: boolean[], arrived: boolean[]): boolean {
  return held_step(leaf, ports, Uint8Array.from(wired.map(Number)), Uint8Array.from(arrived.map(Number)));
}

/**
 * What is wrong with `key` as one more of a flow's taint keys (`taint: [...]`), beside `listed`,
 * or null when nothing is: core's rule (`is_taint_key`), and a key every flow keeps out already
 * (`alwaysTainted`) or one listed, named either case, as the host matches them, or one it never
 * keeps (`neverKept`), which is kept out already, more strictly. Call after {@link ensureReady}.
 */
export function taintKeyProblem(key: string, listed: string[], neverKept: string[] = []): string | null {
  if (!is_taint_key(key)) return "a key is one word, at most 128 characters, without ‹ or ›";
  const same = (k: string) => k.toLowerCase() === key.toLowerCase();
  if (alwaysTainted().some(same)) return `every flow keeps "${key}" out already`;
  if (listed.some(same)) return `"${key}" is listed already`;
  if (neverKept.includes(key)) return `"${key}" is never kept, so it needn't be tainted too`;
  return null;
}

/**
 * What is wrong with `key` as one more of the keys a flow never keeps (`never_keep: [...]`),
 * beside `listed`, or null when nothing is: core's rule (`is_taint_key`), one listed (either
 * case), or one it taints (`tainted`): a key is in one list, and moving it here is stricter, so
 * take it out there first. Call after {@link ensureReady}.
 */
export function neverKeepKeyProblem(key: string, listed: string[], tainted: string[] = []): string | null {
  if (!is_taint_key(key)) return "a key is one word, at most 128 characters, without ‹ or ›";
  if (listed.some((k) => k.toLowerCase() === key.toLowerCase())) return `"${key}" is listed already`;
  if (tainted.includes(key)) return `"${key}" is tainted: take it out there to never keep it`;
  return null;
}

/** The keys every flow keeps out of its records (core's `ALWAYS_TAINTED`: credentials). Call
 *  after {@link ensureReady}. */
export function alwaysTainted(): string[] {
  return always_tainted() as string[];
}

/**
 * The values a family leaf's parameter may take (core's `catalog::FAMILIES`: `math`'s `fn`,
 * `compare`'s `op`, …), or undefined for a param that isn't one. Read once from core. Call after
 * {@link ensureReady}.
 */
export function familyValues(leaf: string, param: string): readonly string[] | undefined {
  families ??= toFamilies(family_params());
  return families.get(leaf)?.get(param);
}
let families: Map<string, Map<string, readonly string[]>> | undefined;
/** The bridge hands a Rust map over as a JS Map (or, nested, as plain objects). */
function toFamilies(raw: unknown): Map<string, Map<string, readonly string[]>> {
  const entries = (m: unknown): [string, unknown][] => (m instanceof Map ? [...m.entries()] : Object.entries(m as Record<string, unknown>));
  return new Map(entries(raw).map(([leaf, params]) => [leaf, new Map(entries(params).map(([p, v]) => [p, v as string[]]))]));
}

/**
 * Wire-time type compatibility (§5), answered by core's `validate::compatible` across the bridge —
 * never a TS reimplementation, so the canvas and core can't disagree about what may connect (I1).
 * `src` is the upstream output type, `dst` the downstream input type. Call after {@link ensureReady}.
 */
export function compatible(src: WType, dst: WType): boolean {
  return wasm_compatible(src, dst) as boolean;
}
// ── The manifest and permission rules, from core (holon-core's manifest.rs): the same ones
// holon-server grants and enforces by, never a TypeScript copy. Call after ensureReady. A
// unit's capabilities by consent name come from `Evaluator.capability_names(hash)`.

/** A manifest item (a capability's consent name, `HttpRequest("a.com")`, or a requirement,
 *  `Limit(max_requests=80)`) as a person reads it on the consent screen; one it doesn't know is
 *  shown as it is. Core's words (holon-author's describe.rs), as `holon check` prints them. */
export function describeItem(item: string): string {
  return describe_item(item);
}

/** `item` in words, as `describeItem`, and beside a secret it reads, where the flow sends it:
 *  `sent` is the deploy preview's (secret → hosts), "read the secret "k", and send it to
 *  https://api.example.com". */
/** What changes in which of a flow's `actions` agents may run, line by line as every place says
 *  it (holon-author's `agents_changed`): a line by the action's name when one changes, one line
 *  from what it was to what it is when more do ("all 123 of its actions except refund, void"). */
export function agentsChanged(was: string[], now: string[], actions: string[]): string[] {
  return agents_changed(was, now, actions);
}

/** What a change asks for, its `AgentRuns` items as one line when there are two or more
 *  (holon-author's `asks_grouped`): each other item as it is. */
export function asksGrouped(needs: string[]): string[] {
  return asks_grouped(needs);
}

/** When a settings change holds, in the owner's three forms (holon-author's `settings_hold`):
 *  `moved`, the port it moves to, if it does; `others`, whether anything else changes with it. */
export function settingsHold(moved: number | undefined, others: boolean): string {
  return settings_hold(moved, others);
}

/** `limit` (a host's name) as a person reads it: holon-author's one table (`LIMIT_LABELS`), so a
 *  limit reads the same in the browser as in the server's sentences and the terminal. */
export function limitLabel(limit: string): string {
  return limit_label(limit);
}

/** A limit's change, as every place says it (holon-author's `limit_changed`):
 *  `request timeout: 45 s → 1 min`. */
/** A limit's value as a person reads it, in the largest unit it is whole in (holon-author's
 *  `limit_shown`): `45 s`. */
export function limitShown(limit: string, n: number): string {
  return limit_shown(limit, n);
}

export function limitChanged(limit: string, was: number | undefined, now: number | undefined): string {
  return limit_changed(limit, was, now);
}

export function describeItemSending(item: string, sent: Record<string, string[]> | undefined): string {
  return describe_item_sending(item, sent ?? null);
}

/** A manifest's items: the capabilities (consent names), then what the deploy settings ask
 *  beyond the host's defaults, then the flow's tags (`Tag("payments")`), sorted as the server
 *  sorts them. */
export function manifestItems(
  capabilities: string[],
  requirements?: { limits?: Record<string, number>; plain_http?: string[]; private_addresses?: boolean; agents?: string[]; unrecorded?: string[]; agent_logs?: boolean; tags?: string[] },
): string[] {
  // A setting left undefined is one not asked for (`tags: settings.tags` of an untagged flow):
  // the bridge reads an absent key as its default, but not an undefined one.
  const asked = requirements && Object.fromEntries(Object.entries(requirements).filter(([, v]) => v !== undefined));
  return manifest_items(capabilities, asked ?? null);
}

/** What starts a flow's runs: `NetworkIngress` for one with routes, else `Clock`. Never optional. */
export function manifestTrigger(capabilities: string[]): string | null {
  return manifest_trigger(capabilities) ?? null;
}

/** Whether a unit with these capabilities reads from outside a run's inputs (the clock, a
 *  secret, state, the network…): a replay can't recompute it, and shows what the run recorded. */
export function readsFromOutside(capabilities: string[]): boolean {
  return reads_from_outside(capabilities);
}

/** What a choice leaf needs next: evaluate the input at a port, or it is decided. */
export type Choice = { need: number } | { done: WValue | null };

/** Core's choice rule: what a `guard` or `coalesce` needs next, given the inputs seen so far
 *  (`undefined`: not evaluated yet, `null`: absent), or its output once decided; `null` for a
 *  leaf that isn't a choice. A replay walks a run by it, as core evaluates one.
 *
 *  Decided absent, core's `Done(None)` crosses the bridge as `{ done: undefined }`; it is `null`
 *  here, as absent is everywhere in the editor and in a run's log (core's `None`, the server's
 *  JSON `null`). Left undefined, a replayed guard that gave nothing read as differing from the
 *  log's null, and every run that stopped at one, a waiting run's, replayed as different. */
export function choiceNext(name: string, seen: (WValue | null | undefined)[]): Choice | null {
  const choice = (choice_next(name, seen.map((v) => (v === undefined ? null : { value: v }))) as Choice | undefined) ?? null;
  return choice && "done" in choice ? { done: choice.done ?? null } : choice;
}

/** Whether a manifest item is required or optional (core's rule), and what that means. */
export function permissionKind(
  item: string,
  optional: string[] | undefined,
  trigger: string | null | undefined,
): { kind: "required" | "optional"; why: string } {
  const kind = permission_kind(item, optional ?? [], trigger ?? null) as "required" | "optional";
  if (kind === "optional") return { kind, why: "the flow runs without it: those calls are refused" };
  return { kind, why: item === trigger ? "it starts the flow's runs: without it the flow pauses" : "the flow needs it to work: without it the flow pauses" };
}

/** What a flow's deployment block (a document's `settings.deployment`, a deployment's
 *  `flow_deployment`) says of `limit`, by the host's name: `default 45 s, at least 30 s: "…"`, and
 *  its floor in the host's unit; null where it says nothing (holon-author's `Deployment::says`). */
export function flowSays(block: unknown, limit: string): { says: string; min?: number } | null {
  if (block === undefined || block === null) return null;
  const text = JSON.stringify(block);
  const says = deployment_says(text, limit);
  if (says === undefined) return null;
  const min = deployment_floor(text, limit);
  return min === undefined ? { says } : { says, min };
}
