// Saving the open flow, and the saved flows around it: which there are and when each was saved.
// (A saved flow isn't placed as a node for now, Palette.tsx SAVED_NOT_PLACED: what offered a
// placed one's newest save, and asked before a save changed ports others placed, went with it.)

import { useCallback, useEffect, useMemo, useState } from "react";
import type { Edge, Viewport } from "@xyflow/react";
import { stoppedSaid } from "./compiler";
import { WORDS } from "./compilingWords";
import { documentUnits } from "./docUnits";
import { listFlows, saveFlow, StaleSave, type FlowDocument } from "./server";
import { savedKeyOf } from "./tabs";
import { printLater } from "./holonText";
import { flowToKeepLater, type KeptFlow } from "./keptFlow";
import type { DerivedServer } from "./canvasOps";
import type { Evaluator } from "./holon";
import type { FlowSettings } from "./DeploySettings";
import type { PrimitiveNodeType } from "./PrimitiveNode";
import type { Notify } from "./ui/Toast";

type Dialogs = { confirm: (message: string, action?: string) => Promise<boolean>; prompt: (message: string, initial?: string) => Promise<string | null> };

export function useSavedFlows({
  refreshOn,
  flowName,
  setFlowName,
  nodes,
  edges,
  settings,
  derived,
  source,
  getViewport,
  ev,
  dialog,
  setSavedKey,
  setSavedOnServer,
  savedAt,
  setSavedAt,
  notify,
}: {
  /** Read the saved flows again when this changes (the page shown, the last save). */
  refreshOn: unknown;
  flowName: string | null;
  setFlowName: (name: string) => void;
  nodes: PrimitiveNodeType[];
  edges: Edge[];
  settings: FlowSettings;
  /** The server the canvas declares (canvasOps.deriveServer), its trace and unit, as of the last
   *  render (null before the first). */
  /** What the canvas declares, once known: a large canvas's is worked out off the page, and a
   *  save waits for it (it rejects when that failed). */
  derived: () => Promise<DerivedServer | null>;
  /** The text kept with the flow (the pane's, as typed), or null. */
  source: string | null;
  getViewport: () => Viewport;
  ev: Evaluator;
  dialog: Dialogs;
  setSavedKey: (key: string) => void;
  setSavedOnServer: (saved: boolean) => void;
  /** The save the flow was opened from or last saved as (tabs.ts `FlowMeta.savedAt`). */
  savedAt: number | null;
  setSavedAt: (at: number | null) => void;
  /** Says what a save did, once (ui/Toast.tsx). */
  notify: Notify;
}) {
  const [savedFlowTimes, setSavedFlowTimes] = useState<Map<string, number>>(new Map());
  useEffect(() => {
    if (refreshOn === null) return;
    listFlows()
      .then((fs) => setSavedFlowTimes(new Map(fs.map((f) => [f.name, f.saved_at_epoch_seconds]))))
      // Not read: what was read last stands (the deployments' read says the server isn't answering).
      .catch(() => undefined);
  }, [refreshOn]);
  const savedFlows = useMemo(() => [...savedFlowTimes.keys()], [savedFlowTimes]);

  // Saving answers its name and what it was saved as (tabs.ts's savedKey), or null when it wasn't.
  const onSave = useCallback(async (): Promise<{ name: string; key: string } | null> => {
    let name = flowName;
    // The save this replaces: the one it was opened from or last saved as, and none since (the
    // server refuses one made from another, so a colleague's or an agent's save isn't lost).
    let base = savedAt;
    if (!name) {
      name = await dialog.prompt("Flow name (letters, digits, - and _ only):");
      if (!name) return null;
      // A draft named now (New opens untitled) mustn't quietly replace a flow saved under that name.
      if (savedFlowTimes.has(name) && !(await dialog.confirm(`A flow named "${name}" is saved already. Replace it with this one?`, "Replace"))) return null;
      base = savedFlowTimes.get(name) ?? null;
      setFlowName(name);
    }
    let carried: ReturnType<typeof documentUnits>;
    try {
      carried = documentUnits(nodes.flatMap((n) => (n.data.body.kind === "Composite" ? [n.data.body.hash] : [])), ev);
    } catch (e) {
      notify(`not saved: ${e instanceof Error ? e.message : String(e)}`, "bad");
      return null;
    }
    // Read before the text is written: an edit while it is must not be compared with this
    // document. (A large canvas's facts may still be on their way: waited for here. An edit made
    // during that wait is the one case left where they are of a later canvas, and the save is
    // then refused, never kept wrong.)
    let facts: DerivedServer | null;
    try {
      facts = await derived();
    } catch (e) {
      // Not kept without its layout, saying "saved": what the graph declares could not be read.
      notify(WORDS.notSavedGraph(stoppedSaid(e)), "bad");
      return null;
    }
    const doc: FlowDocument = {
      nodes: nodes as unknown[],
      edges: edges as unknown[],
      viewport: getViewport(),
      ...carried,
      server: settings,
      ...(facts?.trace ? { trace: facts.trace } : {}),
      ...(source !== null ? { source } : {}),
    };
    // Kept as its text (as typed, or the canvas printed) and where its nodes were moved: a canvas
    // its text doesn't spell isn't saved, as it isn't deployed (keptFlow.ts).
    let flow: KeptFlow & { document: FlowDocument };
    try {
      // Off the page's thread (compiler.ts): both read the whole flow.
      const text = source ?? (await printLater(name, doc, ev, undefined, { flow: name, by: "save" }).promise);
      flow = { ...(await keptOrDraft(doc, text, facts, name)), document: doc };
    } catch (e) {
      notify(`not saved: ${e instanceof Error ? e.message : String(e)}`, "bad");
      return null;
    }
    const saved = name;
    const key = savedKeyOf(nodes, edges, settings, source);
    const kept = (entry: { saved_at_epoch_seconds: number }) => {
      setSavedKey(key);
      setSavedOnServer(true);
      setSavedAt(entry.saved_at_epoch_seconds);
      notify(`saved ${new Date(entry.saved_at_epoch_seconds * 1000).toLocaleTimeString()}`);
      return { name: saved, key };
    };
    const notKept = (e: unknown) => {
      notify(`not saved: ${e instanceof Error ? e.message : String(e)}`, "bad");
      return null;
    };
    try {
      return kept(await saveFlow(name, flow, base));
    } catch (e) {
      if (!(e instanceof StaleSave)) return notKept(e);
      // Saved since it was opened (or before, under a name given now), or removed: replaced only
      // when its author says so.
      const by = `${e.savedBy ? ` by ${e.savedBy}` : ""}, ${e.savedAt === null ? "" : new Date(e.savedAt * 1000).toLocaleString()}`;
      const what =
        e.savedAt === null ? `"${name}" was removed since you opened it.` : base === null ? `A flow named "${name}" is saved already${by}.` : `"${name}" was saved again${by}, since you opened it.`;
      const ask = e.savedAt === null ? "Save yours as it again?" : "Replace that save with yours? It is lost if you do.";
      if (!(await dialog.confirm(`${what} ${ask}`, e.savedAt === null ? "Save" : "Replace"))) return notKept(new Error(what));
      return saveFlow(name, flow, e.savedAt).then(kept, notKept);
    }
  }, [flowName, nodes, edges, getViewport, ev, settings, source, derived, dialog, savedFlowTimes, savedAt, setFlowName, notify, setSavedKey, setSavedOnServer, setSavedAt]);

  return { savedFlowTimes, savedFlows, onSave };
}

/** What a save keeps of `doc`: its text and layout (keptFlow.ts `flowToKeep`, which refuses a
 *  canvas its text doesn't spell); a canvas that doesn't derive a server yet (a draft) is kept as
 *  its text alone, laid out again when it is opened. */
async function keptOrDraft(doc: FlowDocument, text: string, derived: DerivedServer | null, name: string): Promise<KeptFlow> {
  if (!derived || derived.errors.length > 0 || !derived.serverHash) return { text, layout: null };
  return flowToKeepLater(doc, text, derived.serverHash, { flow: name });
}
