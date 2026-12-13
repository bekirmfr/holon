// Undo/redo for the canvas: a debounced snapshot history over {nodes, edges}.

import { useCallback, useEffect, useRef, useState } from "react";
import type { Edge } from "@xyflow/react";
import type { PrimitiveNodeType } from "./PrimitiveNode";
import { History } from "./history";

export type Snapshot = { nodes: PrimitiveNodeType[]; edges: Edge[] };

// Two snapshots are the same when they would be written the same. A snapshot's nodes are fresh
// copies each time, but an untouched node's fields (its data, its position) are the same objects
// as before, so the fields are compared as they are first and written out only where they
// differ: a canvas of 23,469 nodes was written out whole, twice, after every change.
const sameItem = (a: object, b: object): boolean => {
  if (a === b) return true;
  const x = a as Record<string, unknown>;
  const y = b as Record<string, unknown>;
  const keys = Object.keys(x);
  if (keys.length !== Object.keys(y).length) return JSON.stringify(a) === JSON.stringify(b);
  for (const k of keys) if (!Object.is(x[k], y[k]) && JSON.stringify(x[k]) !== JSON.stringify(y[k])) return false;
  for (let i = 0; i < keys.length; i++) if (!(keys[i] in y)) return JSON.stringify(a) === JSON.stringify(b);
  return true;
};
const sameItems = (a: object[], b: object[]): boolean => a.length === b.length && a.every((x, i) => sameItem(x, b[i]));
export const sameSnapshot = (a: Snapshot, b: Snapshot): boolean => a === b || (sameItems(a.nodes, b.nodes) && sameItems(a.edges, b.edges));

export const newHistory = (s: Snapshot) => new History<Snapshot>(s, sameSnapshot);

// Selection and drag flags are normalized out of snapshots — undoing a *selection* would be
// noise, and restoring a node mid-"dragging" would wedge it to the cursor — and so are the sizes
// React Flow measures, as the composite's levels leave them out (CompositeOverlay.tsx): a flow
// opens unmeasured, and measuring it is no edit (it once left undo on, with nothing to undo).
export const snapshotOf = (ns: PrimitiveNodeType[], es: Edge[]): Snapshot => ({
  nodes: ns.map(({ measured: _m, width: _w, height: _h, ...n }) => ({ ...n, selected: false, dragging: false })),
  edges: es.map((e) => ({ ...e, selected: false })),
});

// React Flow has no built-in history, so this is the standard minimal shape: commit a snapshot
// 400ms after the canvas settles (so a drag is ONE entry, not sixty), undo/redo swap between
// past/committed/future. `restoring` marks programmatic setNodes/setEdges (undo, redo, open, new,
// view) so the watcher records them as the new baseline instead of pushing them into history as
// if the user had made an edit. The bookkeeping itself lives in ./history (History), which
// undo/redo hand the live canvas so an edit still inside the debounce window is committed first
// rather than lost. `history` is a ref the caller may swap (view mode sets one aside);
// `histVersion` changes whenever the undo/redo buttons' state may have.
export function useCanvasHistory(
  nodes: PrimitiveNodeType[],
  edges: Edge[],
  setNodes: (ns: PrimitiveNodeType[]) => void,
  setEdges: (es: Edge[]) => void,
  /** Whether undo and redo stand aside now (view mode, a composite open over the canvas). */
  disabled: () => boolean,
) {
  const history = useRef(newHistory({ nodes: [], edges: [] }));
  const restoring = useRef(false);
  const [histVersion, setHistVersion] = useState(0);
  const bump = useCallback(() => setHistVersion((v) => v + 1), []);
  const live = useRef({ nodes, edges });
  live.current = { nodes, edges };

  useEffect(() => {
    if (restoring.current) {
      restoring.current = false;
      history.current.committed = snapshotOf(nodes, edges);
      return;
    }
    const t = setTimeout(() => {
      if (history.current.commit(snapshotOf(nodes, edges))) bump();
    }, 400);
    return () => clearTimeout(t);
  }, [nodes, edges, bump]);

  const applySnapshot = useCallback(
    (s: Snapshot) => {
      restoring.current = true;
      setNodes(s.nodes);
      setEdges(s.edges);
    },
    [setNodes, setEdges],
  );

  const undo = useCallback(() => {
    if (disabled()) return;
    const prev = history.current.undo(snapshotOf(live.current.nodes, live.current.edges));
    if (prev) applySnapshot(prev);
    bump();
  }, [applySnapshot, bump, disabled]);

  const redo = useCallback(() => {
    if (disabled()) return;
    const next = history.current.redo(snapshotOf(live.current.nodes, live.current.edges));
    if (next) applySnapshot(next);
    bump();
  }, [applySnapshot, bump, disabled]);

  // Ctrl/Cmd+Z / Shift+Z / Y — skipped entirely while a text field has focus, so undo inside a
  // param input stays the browser's own text undo, never a canvas mutation under the cursor.
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const t = e.target as HTMLElement | null;
      if (t && (t.tagName === "INPUT" || t.tagName === "TEXTAREA" || t.tagName === "SELECT" || t.isContentEditable)) {
        return;
      }
      if (!(e.ctrlKey || e.metaKey)) return;
      const k = e.key.toLowerCase();
      if (k === "z") {
        e.preventDefault();
        if (e.shiftKey) redo();
        else undo();
      } else if (k === "y") {
        e.preventDefault();
        redo();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [undo, redo]);

  return { history, restoring, histVersion, bump, undo, redo };
}
