// The text pane and the canvas, one flow (docs/L4s/text-pane-L4.md). The last edit wins: what is
// typed drives the canvas when it compiles (one undo step; nodes it didn't touch keep their place
// and id, textSync.ts), and a canvas change writes the text again from the canvas. Moving a node
// changes nothing in the text: a position is not part of the program. The text as typed is kept
// with the tab (FlowMeta's `text`) and saved with the flow while it stands for the canvas, so its
// comments survive; a canvas change that drops comments says so, and undoing it brings them back.
//
// The two are linked by the range each node is written over (docs/L4s/text-graph-link-L4.md): the
// cursor picks the node under it, a node picked on the canvas marks its range, in view mode too,
// where the text also shows the run: what didn't run dimmed, the step marked, values in notes.

import { useCallback, useEffect, useMemo, useRef, useState, type MutableRefObject } from "react";
import type { Edge } from "@xyflow/react";
import type { Evaluator, WValue } from "./holon";
import type { PrimitiveNodeType } from "./PrimitiveNode";
import type { TextLinked, TextNote } from "./TextPane";
import { valueChip } from "./diagnostics";
import { compiledParts, holonErrorOf, printedNameKept, printLater, type TextRange } from "./holonText";
import { andThen, BACKGROUND, compiledNow, doneWith, requestChecked, requestCompiled, Superseded, when, type Compiled, type CompiledOk, type Handle } from "./compiler";
import { restoreUnits } from "./docUnits";
import { WORDS } from "./compilingWords";
import { dimmed, pickAt } from "./textLink";
import { carryOver, commentCount, syncedFromCanvas, type Graph, type Synced } from "./textSync";
import { settingsSaid, syncKeyOf, type FlowMeta, type TextState } from "./tabs";

const WIDTH_KEY = "holon.textWidth";
/** How long typing pauses before the text is compiled: for the person, not the machine. */
const PAUSE_MS = 300;

const message = (e: unknown) => (e instanceof Error ? e.message : String(e));

/** The selected run, as view mode replayed it: the nodes in the order they ran, what each made,
 *  and the step shown. */
export type TextRun = { order: string[]; traces: Map<string, { outputs: (WValue | null)[] }>; step: number | null };

/** A text's ranges and names, by the canvas node each stands for. A node inside a holon's body
 *  stands for none: it is linked through its holon's call. */
type Link = { spans: Map<string, TextRange>; names: Map<string, string> };
function linkOf(spans: Map<string, TextRange>, names: Map<string, string>, toCanvas: Map<string, string>): Link {
  const by = <T,>(m: Map<string, T>) => new Map([...m].flatMap(([t, v]) => (toCanvas.has(t) ? [[toCanvas.get(t)!, v] as const] : [])));
  return { spans: by(spans), names: by(names) };
}

export function useTextPane({
  flow,
  setFlow,
  nodes,
  edges,
  canvasKey,
  live,
  setNodes,
  setEdges,
  ev,
  idRef,
  viewing,
  viewSource = null,
  run,
  onPick,
  onCursorNodes,
}: {
  flow: FlowMeta;
  setFlow: (update: (m: FlowMeta) => FlowMeta) => void;
  nodes: PrimitiveNodeType[];
  edges: Edge[];
  /** The canvas's structure (flowDoc.ts's structuralKey): it changes when the structure does. */
  canvasKey: string;
  live: MutableRefObject<{ nodes: PrimitiveNodeType[]; edges: Edge[] }>;
  setNodes: (update: PrimitiveNodeType[] | ((ns: PrimitiveNodeType[]) => PrimitiveNodeType[])) => void;
  setEdges: (es: Edge[]) => void;
  ev: Evaluator;
  idRef: MutableRefObject<number>;
  viewing: boolean;
  /** In view mode, the text the version shown was kept as (its canvas is compiled from it);
   *  null for a canvas that keeps none: it is printed. */
  viewSource?: string | null;
  /** In view mode, the run shown; null without one. */
  run: TextRun | null;
  /** In view mode, the node the cursor picked (for the side pane). */
  onPick: (id: string) => void;
  /** The nodes the cursor picked, to bring into the canvas's view. */
  onCursorNodes?: (ids: string[]) => void;
}) {
  const text = flow.text;
  const setText = useCallback((update: (t: TextState) => TextState) => setFlow((m) => ({ ...m, text: update(m.text) })), [setFlow]);
  const [status, setStatus] = useState("");
  const [revealSerial, setRevealSerial] = useState(0);
  const [revealId, setRevealId] = useState<string | null>(null);
  const [revealNear, setRevealNear] = useState(false);
  const [width, setWidthState] = useState(() => {
    try {
      return Number(localStorage.getItem(WIDTH_KEY)) || 420;
    } catch {
      return 420;
    }
  });
  const setWidth = useCallback((w: number) => {
    setWidthState(w);
    try {
      localStorage.setItem(WIDTH_KEY, String(Math.round(w)));
    } catch {
      // Not remembered, then.
    }
  }, []);

  // What the text stands for, as of this render.
  const key = useMemo(
    () => syncKeyOf(live.current.nodes, live.current.edges, flow.settings, flow.name),
    // canvasKey changes exactly when the structure does; live.current is read on purpose.
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [canvasKey, flow.settings, flow.name],
  );
  const now = useRef({ flow, key });
  now.current = { flow, key };

  // Texts as typed, by the canvas they stood for: undoing a canvas change brings its text back.
  const typedTexts = useRef(new Map<string, string>());
  const remember = (k: string, t: string) => {
    typedTexts.current.set(k, t);
    if (typedTexts.current.size > 100) typedTexts.current.delete(typedTexts.current.keys().next().value!);
  };
  // The compiled text that stands for the canvas, and which canvas node each of its nodes is.
  type Entry = { key: string; synced: Synced; lines: Map<string, number>; spans: Map<string, TextRange> };
  const synced = useRef<Entry | null>(null);

  /** The canvas as a document to print or match. */
  const canvasDoc = () => ({ nodes: live.current.nodes as unknown[], edges: live.current.edges as unknown[], server: now.current.flow.settings });
  /** What the compiler is told a request is for (the indicator names it). */
  const asked = () => ({ flow: now.current.flow.name, label: now.current.flow.name ? `compile ${now.current.flow.name}` : "compile" });

  /** The sync for the canvas as it is: from the text that stands for it, else the canvas printed.
   *  Compiled off the page's thread (compiler.ts); already had when its compile is kept. */
  const syncedAsk = useCallback((): Handle<Entry> => {
    const { flow: f, key: k } = now.current;
    if (synced.current?.key === k) return doneWith(synced.current);
    const base: Handle<string> = f.text.key === k && f.text.synced !== null ? doneWith(f.text.synced) : printLater(printedNameKept(f.name, f.text.synced), canvasDoc(), ev, undefined, asked());
    return andThen(base, (written) =>
      andThen(requestChecked(written, undefined, asked()), (c) => {
        if (!c.ok) throw holonErrorOf(c);
        // The canvas changed while its text compiled: this is no longer its sync.
        if (now.current.key !== k) throw new Superseded();
        restoreUnits(c.doc, ev);
        const { names, lines, spans } = compiledParts(c);
        const canvas: Graph = { nodes: live.current.nodes, edges: live.current.edges };
        synced.current = { key: k, synced: syncedFromCanvas(canvas, { nodes: c.doc.nodes, edges: c.doc.edges } as Graph, names), lines, spans };
        return doneWith(synced.current);
      }),
    );
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [ev]);

  // What the pane waits on: the canvas written as text, or what was typed compiled. While it
  // does, the text and the canvas are not yet one flow, and the pane says so.
  const [writing, setWriting] = useState(false);
  // `checking`: its steps are had, and it waits only for its text to be checked.
  const [behind, setBehind] = useState<false | "compiling" | "checking">(false);

  // The canvas changed (or the pane opened on it): the text is written again from it, or the
  // text typed for it before comes back.
  useEffect(() => {
    if (!text.open || viewing || text.key === key) return;
    const remembered = typedTexts.current.get(key);
    const before = text.typed ? text.value : null;
    const written = (value: string | null) => {
      const dropped = before !== null && value !== null && remembered === undefined ? commentCount(before) - commentCount(value) : 0;
      if (value !== null) setStatus(dropped > 0 ? `The canvas change wrote the text again: ${dropped === 1 ? "a comment was" : `${dropped} comments were`} dropped. Undo brings ${dropped === 1 ? "it" : "them"} back.` : "");
      synced.current = null;
      setWriting(false);
      setText((t) => ({ ...t, value, key, synced: value, typed: remembered !== undefined }));
    };
    if (remembered !== undefined) return written(remembered);
    const h = printLater(printedNameKept(flow.name, text.synced), canvasDoc(), ev, undefined, { ...asked(), label: flow.name ? `write ${flow.name} as text` : "write the text" });
    if (!h.done) setWriting(true);
    when(h, written, (e) => {
      setStatus(`the canvas can't be written as text yet: ${message(e)}`);
      written(null);
    });
    return () => h.release();
    // Only a new canvas (or opening) writes the text; the text's own fields follow from it.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [text.open, viewing, key]);

  // What was typed, compiled after a pause, off the page's thread: the canvas it stands for, with
  // what it didn't touch where it was. The latest text wins: a compile of an earlier one still
  // running is dropped (compiler.ts ends its worker), and one that answers after the text or the
  // canvas moved on is not applied.
  const timer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const compiling = useRef<Handle<Compiled> | null>(null);
  const applyCompiled = useCallback(
    (typed: string, compiled: CompiledOk, prev: Synced) => {
      const { flow: f, key: k } = now.current;
      restoreUnits(compiled.doc, ev);
      const { names, lines, spans } = compiledParts(compiled);
      const next = { graph: { nodes: compiled.doc.nodes, edges: compiled.doc.edges } as Graph, names };
      const out = carryOver(prev, next, live.current.nodes, (base) => `${base}-${idRef.current++}`);
      // A node kept is the canvas's own (its selection, its measured size), with the text's data.
      const old = new Map(live.current.nodes.map((n) => [n.id, n]));
      const ns = out.nodes.map((n) => {
        const o = old.get(n.id);
        return o ? { ...o, data: n.data, position: n.position } : n;
      });
      // The settings the text says; the limits it doesn't say are the flow's as they were.
      const settings = settingsSaid(compiled.doc.server, f.settings);
      const k2 = syncKeyOf(ns, out.edges, settings, f.name);
      synced.current = { key: k2, synced: { ...next, toCanvas: out.toCanvas }, lines, spans };
      remember(k2, typed);
      setStatus("");
      if (k2 === k) {
        // Only comments or spacing changed: the canvas is as it was.
        setText((t) => ({ ...t, key: k2, synced: typed, typed: true }));
        return;
      }
      setNodes(ns);
      setEdges(out.edges);
      setFlow((m) => ({ ...m, settings, text: { ...m.text, key: k2, synced: typed, typed: true } }));
    },
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [ev, setNodes, setEdges, setFlow, setText],
  );
  const apply = useCallback(
    (typed: string) => {
      compiling.current?.release();
      // The canvas can be edited: it takes the steps of a text that is taken, and until then
      // shows the last one that was.
      const lowered = compiledNow(typed)?.ok === true;
      const h = requestChecked(typed, undefined, asked());
      compiling.current = h;
      const mine = () => compiling.current === h;
      if (!h.done) setBehind(lowered ? "checking" : "compiling");
      const over = () => {
        if (!mine()) return false;
        compiling.current = null;
        setBehind(false);
        return true;
      };
      when(
        h,
        (compiled) => {
          if (!over()) return;
          if (!compiled.ok) {
            setStatus(`${holonErrorOf(compiled).message}. The canvas shows the last version that compiled.`);
            return;
          }
          const nothing: Synced = { graph: { nodes: [], edges: [] }, names: new Map(), toCanvas: new Map() };
          // What the canvas stood for before: had already, but for a canvas changed by hand since.
          const before = syncedAsk();
          const go = (prev: Synced) => {
            // Typed on, or the canvas written over it, while this waited: not this text's turn.
            if (now.current.flow.text.value !== typed) return;
            applyCompiled(typed, compiled, prev);
          };
          when(before, (s) => go(s.synced), () => go(nothing));
        },
        (e) => {
          if (over()) setStatus(`${message(e)}. The canvas shows the last version that compiled.`);
        },
      );
    },
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [syncedAsk, applyCompiled],
  );

  const onEdit = useCallback(
    (typed: string, formatted: boolean) => {
      setText((t) => ({ ...t, value: typed, typed: true }));
      if (timer.current) clearTimeout(timer.current);
      // Formatted, nothing is half typed: no pause to wait for.
      if (formatted) apply(typed);
      else timer.current = setTimeout(() => apply(typed), PAUSE_MS);
    },
    [apply, setText],
  );
  useEffect(
    () => () => {
      if (timer.current) clearTimeout(timer.current);
      compiling.current?.release();
    },
    [],
  );

  // In view mode: the deployed version's text, read only: the text it was kept as, which its
  // canvas is compiled from (so its compile is the one already had); a canvas that keeps none is
  // printed, off the page's thread.
  const viewKey = `${canvasKey}\u0000${flow.name ?? ""}`;
  const [viewPrinted, setViewPrinted] = useState<{ key: string; text: string } | null>(null);
  const printView = viewing && text.open && viewSource === null;
  useEffect(() => {
    if (!printView) return;
    const h = printLater(flow.name, { nodes: nodes as unknown[], edges: edges as unknown[], server: flow.settings }, ev, undefined, { ...asked(), label: flow.name ? `write ${flow.name} as text` : "write the text" });
    let on = true;
    when(
      h,
      (written) => on && setViewPrinted({ key: viewKey, text: written }),
      (e) => on && setViewPrinted({ key: viewKey, text: `// the deployed version can't be written as text: ${message(e)}\n` }),
    );
    return () => {
      on = false;
      h.release();
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [printView, viewKey, ev]);
  const viewText = !viewing || !text.open ? null : (viewSource ?? (viewPrinted?.key === viewKey ? viewPrinted.text : null));

  // The text shown, linked to the canvas: while editing, while it stands for the canvas (not
  // half typed, nor with a mistake); in view mode, the deployed version's text compiled and
  // matched to its canvas as an edit text is (a printed text compiles to the same graph).
  const linking = text.open && !viewing && text.key === key && text.value === text.synced;
  const [linkTick, setLinkTick] = useState(0);
  useEffect(() => {
    if (!linking || synced.current?.key === key) return;
    const h = syncedAsk();
    let on = true;
    when(h, () => on && setLinkTick((n) => n + 1));
    return () => {
      on = false;
      h.release();
    };
  }, [linking, key, text.synced, syncedAsk]);
  const editLink = useMemo((): Link | null => {
    if (!linking) return null;
    let s = synced.current?.key === key ? synced.current : null;
    // Without workers it is compiled here and now, as it was.
    if (!s && !BACKGROUND) {
      const h = syncedAsk();
      s = h.done && !h.failed ? (h.value ?? null) : null;
    }
    return s ? linkOf(s.spans, s.synced.names, s.synced.toCanvas) : null;
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [linking, text.synced, key, syncedAsk, linkTick]);
  const [viewLinked, setViewLinked] = useState<{ text: string; link: Link } | null>(null);
  useEffect(() => {
    if (viewText === null) return;
    const h = requestCompiled(viewText, undefined, asked());
    let on = true;
    when(
      h,
      (c) => {
        if (!on) return;
        if (!c.ok) return setViewLinked(null);
        restoreUnits(c.doc, ev);
        const { names, spans } = compiledParts(c);
        const s = syncedFromCanvas({ nodes, edges }, { nodes: c.doc.nodes, edges: c.doc.edges } as Graph, names);
        setViewLinked({ text: viewText, link: linkOf(spans, names, s.toCanvas) });
      },
      () => on && setViewLinked(null),
    );
    return () => {
      on = false;
      h.release();
    };
    // The text is this canvas's: they change together.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [viewText, ev]);
  const viewLink = viewText !== null && viewLinked?.text === viewText ? viewLinked.link : null;
  const link = viewing ? viewLink : editLink;

  // What is picked on the canvas (in view mode, the node in the side pane), and the run, as
  // ranges of the text.
  const selectedIds = viewing ? (flow.inspectNode ?? "") : nodes.filter((n) => n.selected).map((n) => n.id).join(" ");
  const linked = useMemo((): TextLinked | undefined => {
    if (!link) return undefined;
    const rangeOf = (id: string) => link.spans.get(id);
    const marks = selectedIds === "" ? [] : selectedIds.split(" ").flatMap((id) => rangeOf(id) ?? []);
    const reveal = revealId ? (rangeOf(revealId) ?? null) : null;
    if (!viewing || !run) return { marks, dims: [], step: null, reveal, revealSerial, revealNear, notes: [] };
    const ran = new Set(run.order);
    const atStep = run.step === null ? undefined : run.order[run.step];
    // Notes for what is named (one value each: a route's `req` is a whole request), the node at
    // the step and the one picked: not every node.
    const named = [...link.names.keys()].filter((id) => run.traces.get(id)?.outputs.length === 1);
    const noted = new Set([...named, ...(atStep ? [atStep] : []), ...(flow.inspectNode ? [flow.inspectNode] : [])]);
    const notes: TextNote[] = [...noted].flatMap((id) => {
      const r = rangeOf(id);
      const outputs = run.traces.get(id)?.outputs;
      // A node with no outputs (a write, say) has no value to note.
      if (!r || !ran.has(id) || !outputs || outputs.length === 0) return [];
      const ports = nodes.find((n) => n.id === id)?.data.outputs ?? [];
      const said = outputs.length === 1 ? valueChip(outputs[0] ?? null) : outputs.map((v, i) => `${ports[i]?.name ?? i}: ${valueChip(v ?? null)}`).join("  ");
      return [{ at: r.to, text: said, none: outputs.every((v) => v === null) }];
    });
    return { marks, dims: dimmed(link.spans, (id) => ran.has(id)), step: (atStep && rangeOf(atStep)) || null, reveal, revealSerial, revealNear, notes };
  }, [link, selectedIds, viewing, run, flow.inspectNode, nodes, revealId, revealSerial, revealNear]);

  // The cursor picks the node under it: selected on the canvas, or in view mode shown in the
  // side pane (of several written as one, the outermost that ran: lowering makes it last, as the
  // `equals` of a match arm's `"add"` comes after its const). In view mode a selection picks
  // nothing: a row picked on the canvas selects its mark, and shows its own node (useCanvasLevel's
  // onPicked), not the one the selection's end lands on.
  const onCursor = useCallback(
    (offset: number, anchor = offset) => {
      if (!link) return;
      if (viewing && anchor !== offset) return;
      const ids = pickAt(link.spans, offset);
      if (ids.length === 0) return;
      if (viewing) {
        const ran = ids.filter((id) => run?.order.includes(id));
        const id = ran[ran.length - 1] ?? ids[ids.length - 1];
        onPick(id);
        onCursorNodes?.([id]);
        return;
      }
      const picked = new Set(ids);
      setNodes((ns) => ns.map((n) => (Boolean(n.selected) === picked.has(n.id) ? n : { ...n, selected: picked.has(n.id) })));
      onCursorNodes?.(ids);
    },
    [link, viewing, run, onPick, setNodes, onCursorNodes],
  );

  const toggle = useCallback(() => setText((t) => ({ ...t, open: !t.open })), [setText]);

  /** Scrolls the text to a node's range: centred, or `near` (a node clicked on the canvas) only
   *  when it is out of view. */
  const revealNode = useCallback((id: string, near = false) => {
    setRevealId(id);
    setRevealNear(near);
    setRevealSerial((s) => s + 1);
  }, []);

  return {
    open: text.open,
    /** The canvas shows an earlier text while what was typed compiles. */
    behind: !viewing && behind !== false,
    toggle,
    revealNode,
    pane: {
      text: viewing ? (viewText ?? "") : (text.value ?? ""),
      readOnly: viewing,
      onEdit,
      linked,
      onCursor,
      status: viewing ? (viewText === null && printView ? WORDS.writing : "") : behind === "checking" ? WORDS.checking : behind ? WORDS.behind : writing ? WORDS.writing : status,
      width,
      onWidth: setWidth,
      onClose: toggle,
    },
  };
}
