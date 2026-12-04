// A size and handles for each node the canvas has not drawn yet (a trial). The canvas library
// draws only the nodes in view (`onlyRenderVisibleElements`) once it knows where each node's
// handles are; a node it has not measured it draws regardless, to measure it: every node of a
// flow once, 23,469 of them for the workroom, which is what froze the page. Told a size and
// handles up front, it draws a node when the node comes into view, and measures it then.
//
// What is told is an estimate (the tidy layout's: canvasTidy.ts), used only for a node off
// screen: which nodes and wires are in view, and where a wire to a node out of view heads. A
// node that was drawn has its measured size, and is passed as it is.

import { Position, type Node } from "@xyflow/react";
import { estimateHeight } from "./canvasTidy";
import { TIDY } from "./graphLayout";

type Port = { name: string };
type Sizable = Node & { data: { inputs?: Port[]; outputs?: Port[]; params?: unknown[]; hiddenInputs?: boolean } };

// The rows a node draws (PrimitiveNode.tsx; the same numbers as canvasTidy.ts).
const HEAD = 30;
const ROW = 22;
const DOT = 8;

/** One sized copy for each node object: an unchanged node in gives the same node out, so the
 *  canvas does not take it for a changed one. */
const sizedOf = new WeakMap<object, object>();

export function sized<N extends Sizable>(n: N): N {
  if (n.measured?.width !== undefined || n.handles !== undefined) return n;
  const had = sizedOf.get(n) as N | undefined;
  if (had) return had;
  const width = n.width ?? TIDY.nodeWidth;
  const height = n.height ?? estimateHeight(n);
  const row = (i: number) => HEAD + i * ROW + (ROW - DOT) / 2;
  const handles = [
    ...(n.data.hiddenInputs ? [] : (n.data.inputs ?? [])).map((p, i) => ({ id: p.name, type: "target" as const, position: Position.Left, x: -DOT / 2, y: row(i), width: DOT, height: DOT })),
    ...(n.data.outputs ?? []).map((p, i) => ({ id: p.name, type: "source" as const, position: Position.Right, x: width - DOT / 2, y: row(i), width: DOT, height: DOT })),
  ];
  const s = { ...n, initialWidth: width, initialHeight: height, handles };
  sizedOf.set(n, s);
  return s;
}

/** What a fit is asked (the canvas library's own options, those the editor uses). */
export type FitOptions = { nodes?: { id: string }[]; padding?: number; duration?: number; minZoom?: number; maxZoom?: number };

/** The view that shows `nodes` in a pane of `width` by `height`: each node counted by its size,
 *  measured or estimated. `fromStart`: when they don't fit at the smallest zoom, the view is put
 *  at their top left (a flow's start) and not at their middle, which in a large flow is often
 *  empty. Null when there is nothing to fit, or no pane yet. */
export function fitOf(nodes: Sizable[], width: number, height: number, minZoom: number, maxZoom: number, padding: number, fromStart: boolean): { x: number; y: number; zoom: number } | null {
  if (nodes.length === 0 || !(width > 0) || !(height > 0)) return null;
  let left = Infinity;
  let top = Infinity;
  let right = -Infinity;
  let bottom = -Infinity;
  for (const n of nodes) {
    const w = n.measured?.width ?? n.width ?? TIDY.nodeWidth;
    const h = n.measured?.height ?? n.height ?? estimateHeight(n);
    left = Math.min(left, n.position.x);
    top = Math.min(top, n.position.y);
    right = Math.max(right, n.position.x + w);
    bottom = Math.max(bottom, n.position.y + h);
  }
  const padX = width * padding;
  const padY = height * padding;
  const fits = Math.min((width - 2 * padX) / Math.max(right - left, 1), (height - 2 * padY) / Math.max(bottom - top, 1));
  const zoom = Math.min(Math.max(fits, minZoom), maxZoom);
  if (fromStart && fits < minZoom) return { x: padX - left * zoom, y: padY - top * zoom, zoom };
  return { x: width / 2 - ((left + right) / 2) * zoom, y: height / 2 - ((top + bottom) / 2) * zoom, zoom };
}
