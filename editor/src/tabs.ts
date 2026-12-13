// Open flows, one tab each. The canvas shows the active tab; every other tab is kept whole (its
// canvas, undo history, deploy settings, mode and the run it was looking at) and put back when
// picked. A tab is in edit mode (the flow as edited: draft or saved) or view mode (what is
// deployed, read only, with its runs); view needs a deployment.

import type { Edge } from "@xyflow/react";
import type { PrimitiveNodeType } from "./PrimitiveNode";
import type { FlowDocument, LogEntry } from "./server";
import type { FlowSettings } from "./DeploySettings";
import { DEFAULT_SETTINGS } from "./DeploySettings";
import { documentKey, structuralKey } from "./flowDoc";
import { restoreDocument } from "./docUnits";
import { sourceOf } from "./holonText";
import { primitiveCatalog, type Evaluator } from "./holon";
import { withTriggers } from "./canvasOps";
import type { History } from "./history";
import { newHistory, snapshotOf, type Snapshot } from "./useCanvasHistory";
import { levelOf, type CanvasLevel } from "./canvasLevel";

type Viewport = { x: number; y: number; zoom: number };

/** The flow as edited, set aside while its deployment is viewed. */
export type EditCopy = { nodes: PrimitiveNodeType[]; edges: Edge[]; viewport: Viewport; history: History<Snapshot>; dirty: boolean };

/** What a tab holds about its flow besides the canvas: the app keeps it as one state, so a field
 *  added here is captured and restored with the tab, with nothing else to touch. */
export type FlowMeta = {
  name: string | null;
  /** Whether it exists as a saved flow (opened from one, or saved since). */
  saved: boolean;
  /** The save it was opened from or last saved as, by its stamp: what saving it replaces, and no
   *  save made since (useSavedFlows.ts); null for one not saved. */
  savedAt: number | null;
  settings: FlowSettings;
  /** What it was last saved or opened as (App's savedKeyOf); "" for one never saved. */
  savedKey: string;
  /** What opening it found wrong (units that could not be restored), said once when it is shown. */
  notice: string;
  /** The deployment shown, in view mode; null in edit mode. */
  viewing: string | null;
  /** The version (unit, hex) whose canvas view mode shows: the deployment's current one, or the
   *  earlier one the selected run ran on. */
  viewUnit: string | null;
  viewTrace: Record<string, string[]> | undefined;
  selectedRun: LogEntry | null;
  step: number | null;
  inspectNode: string | null;
  /** The text pane (useTextPane.ts). */
  text: TextState;
  /** The canvas's level: its statements, or its nodes (canvasLevel.ts). */
  level: CanvasLevel;
};

/** The flow's text as the pane holds it (docs/L4s/text-pane-L4.md). */
export type TextState = {
  open: boolean;
  /** What the pane shows: as typed, or the canvas printed; null until it is first shown. */
  value: string | null;
  /** The canvas (syncKeyOf) that `synced` stands for: when the canvas's differs, it changed
   *  since, and the text is written again from it. */
  key: string;
  /** The last text that compiled to that canvas (what `value` was, before any mistake since). */
  synced: string | null;
  /** Whether `value` is as the person typed it (kept and saved with the flow), not a printing. */
  typed: boolean;
  /** Why the pane is empty, where the compiler said this canvas can't be written as text: the
   *  tab's, said whenever the pane is empty for that reason (also after another tab or View). */
  cant?: string;
};

/** How wide a window opens a tab with its text beside the canvas: below it, the pane would leave
 *  the canvas too narrow to work on, so it opens on asking (docs/L4s/text-graph-link-L4.md). */
export const TEXT_OPEN_WIDTH = 1600;
const roomForText = () => typeof window !== "undefined" && window.innerWidth >= TEXT_OPEN_WIDTH;

/** A tab's text before any: open by default where there is room (text is the easier way in), the
 *  toggle closes it. */
export function noText(): TextState {
  return { open: roomForText(), value: null, key: "", synced: null, typed: false };
}

/** What the text stands for: the canvas's structure, its settings and its name. */
export const syncKeyOf = (ns: { id: string; data: unknown }[], es: Edge[], settings: FlowSettings, name: string | null) =>
  `${structuralKey(ns, es)}\u0000${JSON.stringify(settings)}\u0000${name ?? ""}`;

/** Everything one tab holds: its flow (`meta`), and the canvas plumbing kept outside React state.
 *  In view mode `nodes`/`edges` are the deployed flow's, and the flow as edited waits in
 *  `beforeView` (null for a tab opened to view: edit loads it then). */
export type TabState = {
  meta: FlowMeta;
  nodes: PrimitiveNodeType[];
  edges: Edge[];
  viewport: Viewport;
  history: History<Snapshot>;
  /** The next node id's counter: past every id the canvas holds. */
  idCounter: number;
  beforeView: EditCopy | null;
  viewDoc: FlowDocument | null;
  /** Unsaved changes, as of when it was set aside. */
  dirty: boolean;
};

export type Mode = "edit" | "view";

/** What a save records, for unsaved-change tracking: the canvas plus the server draft. */
export const savedKeyOf = (ns: PrimitiveNodeType[], es: Edge[], settings: FlowSettings, source: string | null = null) =>
  documentKey(ns, es) + JSON.stringify(settings) + (source === null ? "" : `\u0000${source}`);

/** The text a save keeps with the flow: the pane's, when it was typed and stands for the canvas. */
export const sourceToSave = (t: TextState, key: string): string | null => (t.typed && t.key === key && t.value !== null && t.value === t.synced ? t.value : null);

/** The limits a flow's text says, in its `keep` line: the rest only the deploy settings do. */
export const TEXT_LIMITS = ["keep_runs", "keep_run_days"];

/** A document's deploy settings, with the defaults for what it doesn't say. */
export function settingsOf(server: FlowDocument["server"]): FlowSettings {
  return {
    port: server?.port ?? DEFAULT_SETTINGS.port,
    ...(server?.requirements ? { requirements: server.requirements } : {}),
    ...(server?.browsers ? { browsers: server.browsers } : {}),
    ...(server?.tags?.length ? { tags: server.tags } : {}),
    ...(server?.taint?.length ? { taint: server.taint } : {}),
    ...(server?.never_keep?.length ? { never_keep: server.never_keep } : {}),
  };
}

/** A flow's settings once a typed text, whose document's settings are `server`, is applied over
 *  `was`, the flow's before: everything the text says (port, browsers, tags, taint, never_keep, optional,
 *  keep), and what only the deploy settings say (the other limits, the exceptions) as it was. */
export function settingsSaid(server: FlowDocument["server"], was: FlowSettings): FlowSettings {
  const { requirements: said, ...rest } = settingsOf(server);
  const { optional: _, limits: before, ...unsaid } = was.requirements ?? {};
  const optional = said?.optional;
  const limits = { ...Object.fromEntries(Object.entries(before ?? {}).filter(([name]) => !TEXT_LIMITS.includes(name))), ...said?.limits };
  const requirements = { ...unsaid, ...(Object.keys(limits).length > 0 ? { limits } : {}), ...(optional && optional.length > 0 ? { optional } : {}) };
  return { ...rest, ...(Object.keys(requirements).length > 0 ? { requirements } : {}) };
}

/** A fresh flow's meta, in edit mode. */
export function blankMeta(name: string | null): FlowMeta {
  return {
    name,
    saved: false,
    savedAt: null,
    settings: DEFAULT_SETTINGS,
    savedKey: "",
    notice: "",
    viewing: null,
    viewUnit: null,
    viewTrace: undefined,
    selectedRun: null,
    step: null,
    inspectNode: null,
    text: noText(),
    level: levelOf(name),
  };
}

/** A fresh, empty flow in edit mode. */
export function blankTab(name: string | null): TabState {
  return {
    meta: blankMeta(name),
    nodes: [],
    edges: [],
    viewport: { x: 0, y: 0, zoom: 1 },
    history: newHistory(snapshotOf([], [])),
    idCounter: 0,
    beforeView: null,
    viewDoc: null,
    dirty: false,
  };
}

/** One field of `FlowMeta` as a setter, value or updater, like useState's. */
export function metaSetter<K extends keyof FlowMeta>(
  setMeta: (update: (m: FlowMeta) => FlowMeta) => void,
  key: K,
): (value: FlowMeta[K] | ((prev: FlowMeta[K]) => FlowMeta[K])) => void {
  return (value) =>
    setMeta((m) => ({ ...m, [key]: typeof value === "function" ? (value as (p: FlowMeta[K]) => FlowMeta[K])(m[key]) : value }));
}

/** What a tab is, as its label says: deployed (a deployment has its name), saved, or a draft
 *  never saved. */
export function tabKind(t: { name: string | null; saved: boolean }, deployed: (name: string) => boolean): "deployed" | "saved" | "draft" {
  if (t.name !== null && deployed(t.name)) return "deployed";
  return t.saved ? "saved" : "draft";
}

/**
 * What opening a saved flow from the flows page does, given the open tabs: go to its tab when it
 * is open (`"switch"`: its unsaved changes are never thrown away by a plain open; "reload saved"
 * is offered beside it for that), or open it in a new tab (`"load"`).
 */
export function openChoice(target: string, tabs: { name: string | null }[]): "switch" | "load" {
  return tabs.some((t) => t.name === target) ? "switch" : "load";
}

/** Which tab to show when `closing` (the active one) closes: the one before it, else after. */
export function nextAfterClose(ids: number[], closing: number): number | null {
  const at = ids.indexOf(closing);
  const rest = ids.filter((id) => id !== closing);
  if (rest.length === 0) return null;
  return rest[Math.max(0, at - 1)];
}

/** A flow document as a tab: its composites put back into the workspace first, its node-id
 *  counter past every id it holds. `saved`: it is the saved flow of that name (else a draft,
 *  unsaved until saved), the save stamped `savedAt`. */
export function tabFromDocument(name: string | null, doc: FlowDocument, saved: boolean, ev: Evaluator, savedAt: number | null = null): TabState {
  // A preimage is re-hashed on insert, so a tampered entry can only add a unit nobody
  // points at, never stand in for one.
  const failed = restoreDocument(doc, ev);
  // Saved before sinks took their trigger: given it now (canvasOps.withTriggers).
  const { nodes: ns, edges: es } = withTriggers(doc.nodes as PrimitiveNodeType[], doc.edges as Edge[], primitiveCatalog());
  let msg = failed ? `some saved units could not be restored: ${failed}` : "";
  const missing = ns.filter((n) => {
    if (n.data.body.kind !== "Composite") return false;
    try {
      ev.get_unit(n.data.body.hash);
      return false;
    } catch {
      return true;
    }
  });
  if (missing.length > 0) {
    msg = `${missing.length} grouped node(s) can't be resolved (saved before composites were stored) — rebuild them, then save`;
  }
  const server = settingsOf(doc.server);
  // The text it was saved with, as typed, when it stands for this canvas: one that says something
  // else is left out, and the pane prints the canvas (holonText.ts `sourceOf`).
  const source = sourceOf(name, doc);
  const text: TextState = source ? { open: roomForText(), value: source, key: syncKeyOf(ns, es, server, name), synced: source, typed: true } : noText();
  // A loaded flow's node ids carry the counters they were minted with: the next id must
  // start past all of them, or a drop would mint a colliding one.
  let max = -1;
  for (const n of ns) for (const m of n.id.matchAll(/\d+/g)) max = Math.max(max, Number(m[0]));
  return {
    ...blankTab(name),
    meta: { ...blankMeta(name), saved, savedAt: saved ? savedAt : null, settings: server, savedKey: saved ? savedKeyOf(ns, es, server, source) : "", notice: msg, text },
    nodes: ns,
    edges: es,
    viewport: doc.viewport,
    history: newHistory(snapshotOf(ns, es)),
    idCounter: max + 1,
  };
}

/** A new, empty flow's tab: nothing to save until something is placed. */
export const freshTab = (name: string | null): TabState => ({ ...blankTab(name), meta: { ...blankMeta(name), savedKey: savedKeyOf([], [], DEFAULT_SETTINGS) } });
