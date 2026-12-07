// The text pane and the canvas, one flow (docs/L4s/text-pane-L4.md). The last edit wins: what is
// typed drives the canvas when it compiles (one undo step; nodes it didn't touch keep their place
// and id, textSync.ts), and a canvas change writes the text again from the canvas. Moving a node
// changes nothing in the text: a position is not part of the program. The text as typed is kept
// with the tab (FlowMeta's `text`) and saved with the flow while it stands for the canvas, so its
// comments survive; a canvas change that drops comments says so, and undoing it brings them back.
//
// From a key typed until its text is taken, the canvas is locked (`locked`): the pane holds text
// that is not the canvas's, and a canvas change then would write the text again from the canvas
// and lose what was typed. A text refused, or one the compiler failed on, is still not taken: the
// canvas stays locked until the text is (fixed, typed back to the text taken last, or asked again
// where the compiler failed), and says why (`held`). The text's steps are drawn as soon as they are lowered (`onCandidate`), to
// be looked at, not edited: they are not the flow's nodes until the text's check has passed, so a
// text refused leaves nothing behind (the flow is as it was, its undo history too), and nothing
// saved, deployed or carried to another tab is of a text not checked.
//
// One rule for every answer that comes later (the canvas written as text, a text's steps, its
// verdict): what is typed is the newest truth. An answer is used only if nothing was typed since
// it was asked for (`newest`, `edits`); otherwise it is dropped, and the text typed since is
// asked in its turn. A tab come back to with a text typed and not yet taken asks for it again.
// What fails in the compiler itself (its worker did not load, stopped, or took too long:
// compiler.ts's CompilerFailed) is said as that, not as a mistake in the text.
//
// The two are linked by the range each node is written over (docs/L4s/text-graph-link-L4.md): the
// cursor picks the node under it, a node picked on the canvas marks its range, in view mode too,
// where the text also shows the run: what didn't run dimmed, the step marked, values in notes.

import { useCallback, useEffect, useMemo, useRef, useState, type MutableRefObject } from "react";
import type { Edge } from "@xyflow/react";
import type { Evaluator, WValue } from "./holon";
import type { PrimitiveNodeType } from "./PrimitiveNode";
import { askText, type TextLinked, type TextNote } from "./TextPane";
import { valueChip } from "./diagnostics";
import { compiledParts, holonErrorOf, printedNameKept, printLater, type TextRange } from "./holonText";
import { andThen, BACKGROUND, CompilerFailed, doneWith, requestChecked, requestCompiled, requestVerdict, stoppedSaid, Superseded, when, type Compiled, type CompiledOk, type Handle, type Verdict } from "./compiler";
import { restoreUnits } from "./docUnits";
import { WORDS } from "./compilingWords";
import { dimmed, pickAt } from "./textLink";
import { carryOver, commentCount, syncedFromCanvas, type Graph, type Synced } from "./textSync";
import { settingsSaid, syncKeyOf, type FlowMeta, type TextState } from "./tabs";

const WIDTH_KEY = "holon.textWidth";
/** How long typing pauses before the text is compiled: for the person, not the machine. */
const PAUSE_MS = 300;

const message = (e: unknown) => (e instanceof Error ? e.message : String(e));

/** The pane holds text as typed that is not the text taken last (the canvas's). An emptied pane
 *  is as one that never held any: a canvas that can't be written as text has none to go back to. */
const notTaken = (t: TextState) => t.typed && t.value !== null && t.value !== (t.synced ?? "");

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
  tabId = 0,
  onCandidate,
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
  /** The tab shown: what is typed in one is not another's. */
  tabId?: number | string;
  /** The steps of the text typed, to draw while its check runs (not to edit: they are not the
   *  flow's until it is taken); null when there are none to draw. */
  onCandidate?: (drawn: { nodes: PrimitiveNodeType[]; edges: Edge[] } | null) => void;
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
  // What was typed is ahead of the canvas: `pause`, it waits for the typing to pause;
  // `compiling`, for its steps; `checking`, its steps are drawn and its text is being checked.
  const [ahead, setAhead] = useState<false | "pause" | "compiling" | "checking">(false);
  const aheadNow = useRef(ahead);
  aheadNow.current = ahead;
  // The text as last typed: set as the key is taken, before any drawing, so an answer that
  // arrives in between is held to it.
  const newest = useRef<string | null>(null);
  // One rule for both directions: whichever side is being translated, the other takes no edit.
  // While the canvas is written as text (`writing`) the text takes none, as the canvas takes
  // none while what was typed is worked on (`ahead`). The owner's, 2026-12-05 ("Lock the code"):
  // code typed over the old code while the canvas's change was still being written undid that
  // change without a word when it was taken.
  const writingNow = useRef(writing);
  writingNow.current = writing;
  // The same rule, as long as it holds: the canvas takes no edit while the pane holds typed text
  // that was not taken (`untaken`), whatever the reason. `ahead` is only where the work on that
  // text stands (what the canvas says meanwhile); once the work ended without the text taken,
  // `held` is why: the text has a mistake, or the compiler failed (not the text's fault: asked
  // again, `retry`). The owner's, 2026-12-06 ("Keep it locked"): with the canvas free after a
  // refusal, a change made on it wrote the text again and what was typed was lost without a word.
  const untaken = !viewing && notTaken(text);
  const untakenNow = useRef(untaken);
  untakenNow.current = untaken;
  const [held, setHeld] = useState<null | "mistake" | "failed">(null);
  /** Counted up to have the text written from the canvas again (`back`, on a canvas that moved). */
  const [rewrite, setRewrite] = useState(0);
  // The other way round, the same rule: a canvas change that could not be written as text because
  // the compiler failed leaves the text older than the canvas. The text takes no edit until it
  // is the canvas's (`stale`): typed in, the old text's steps were laid over the canvas and the
  // change made there was undone without a word (review of 2026-12-07). The ways out: the
  // writing asked again (`rewriteAgain`, a button; another canvas change; the pane opened again)
  // and succeeding, or the canvas change undone (the text is that canvas's again).
  //
  // Read from what the pane holds, not from what an effect has got round to: `older` is the
  // text being another canvas's than the one drawn, with nothing typed waiting. From the render
  // the canvas changes in (or the tab comes back) the text takes no edit, before the writing is
  // asked, while it is written and after it failed. A flag an effect sets left one render in
  // which the old text took a key (review of 2026-12-08).
  const older = !viewing && text.open && text.key !== key && ahead === false && !untaken;
  const olderNow = useRef(older);
  olderNow.current = older;
  /** The writing that failed: this tab's, for this canvas (another tab's writing says nothing of it). */
  const [failedFor, setFailedFor] = useState<{ tab: number | string; key: string } | null>(null);
  /** What the pane says while its text is stale: gone with it, whichever way out was taken. */
  const [staleWhy, setStaleWhy] = useState("");
  const stale = older && failedFor !== null && failedFor.tab === tabId && failedFor.key === key;
  const rewriteAgain = useCallback(() => setRewrite((n) => n + 1), []);

  // The canvas changed (or the pane opened on it): the text is written again from it, or the
  // text typed for it before comes back.
  useEffect(() => {
    if (!text.open || viewing || text.key === key) return;
    // What is typed is ahead of the canvas, which is locked meanwhile: should the canvas change
    // all the same, the text typed is not written over. It is applied when it is taken.
    if (aheadNow.current !== false || untakenNow.current) return;
    const remembered = typedTexts.current.get(key);
    const before = text.typed ? text.value : null;
    const written = (value: string | null) => {
      const dropped = before !== null && value !== null && remembered === undefined ? commentCount(before) - commentCount(value) : 0;
      if (value !== null) setStatus(dropped > 0 ? `The canvas change wrote the text again: ${dropped === 1 ? "a comment was" : `${dropped} comments were`} dropped. Undo brings ${dropped === 1 ? "it" : "them"} back.` : "");
      synced.current = null;
      setWriting(false);
      setFailedFor((f) => (f?.tab === tabId ? null : f));
      setText((t) => ({ ...t, value, key, synced: value, typed: remembered !== undefined }));
    };
    if (remembered !== undefined) return written(remembered);
    const h = printLater(printedNameKept(flow.name, text.synced), canvasDoc(), ev, undefined, { ...asked(), label: flow.name ? `write ${flow.name} as text` : "write the text" });
    if (!h.done) setWriting(true);
    when(h, written, (e) => {
      // The compiler failing says nothing of the canvas: the text it had stays, older than the
      // canvas now, and locked until it is written (`stale`).
      if (e instanceof CompilerFailed) {
        setStatus("");
        setStaleWhy(WORDS.staleCode(stoppedSaid(e)));
        setFailedFor({ tab: tabId, key });
        return setWriting(false);
      }
      setStatus(`the canvas can't be written as text yet: ${message(e)}`);
      written(null);
    });
    return () => {
      // Let go (another tab, View, the canvas changed again): nothing is being written for this
      // pane any more, so its text is not left locked. Where it still differs from its canvas
      // (back on the tab, the next change) it is asked again.
      h.release();
      setWriting(false);
    };
    // Only a new canvas (or opening) writes the text; the text's own fields follow from it.
    // The tab too: two tabs can hold the same canvas (the same sample opened twice), and coming
    // back to one whose text is older was then no change of `key`, so nothing was asked and the
    // text stayed older (found by the row that switches tabs, 2026-12-08).
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [text.open, viewing, key, rewrite, tabId]);

  // What was typed, compiled after a pause, off the page's thread: the canvas it stands for, with
  // what it didn't touch where it was. The latest text wins: a compile of an earlier one still
  // running is dropped (compiler.ts ends its worker), and one that answers after the text or the
  // canvas moved on is not applied.
  const timer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const compiling = useRef<Handle<Compiled> | null>(null);
  const verdict = useRef<Handle<Verdict> | null>(null);
  /** A text's steps laid over the canvas as it was (`from`): what is drawn while the text is
   *  checked, and what the flow becomes when it is taken. */
  type Laid = { typed: string; from: string; to: string; nodes: PrimitiveNodeType[]; edges: Edge[]; settings: FlowMeta["settings"]; entry: Entry };
  const laid = useRef<Laid | null>(null);
  const layOver = (typed: string, compiled: CompiledOk, prev: Synced): Laid => {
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
    const to = syncKeyOf(ns, out.edges, settings, f.name);
    return { typed, from: k, to, nodes: ns, edges: out.edges, settings, entry: { key: to, synced: { ...next, toCanvas: out.toCanvas }, lines, spans } };
  };
  /** The text is taken: its steps are the flow's (one undo step). */
  const take = useCallback(
    (l: Laid) => {
      synced.current = l.entry;
      remember(l.to, l.typed);
      setStatus("");
      setHeld(null);
      if (l.to === l.from) {
        // Only comments or spacing changed: the canvas is as it was.
        setText((t) => ({ ...t, key: l.to, synced: l.typed, typed: true }));
        return;
      }
      setNodes(l.nodes);
      setEdges(l.edges);
      setFlow((m) => ({ ...m, settings: l.settings, text: { ...m.text, key: l.to, synced: l.typed, typed: true } }));
    },
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [setNodes, setEdges, setFlow, setText],
  );
  /** What was typed is no longer ahead: taken, refused, or not this tab's any more. */
  const settle = useCallback(() => {
    compiling.current?.release();
    verdict.current?.release();
    compiling.current = null;
    verdict.current = null;
    laid.current = null;
    setAhead(false);
    onCandidate?.(null);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);
  const apply = useCallback(
    (typed: string) => {
      compiling.current?.release();
      verdict.current?.release();
      verdict.current = null;
      newest.current = typed;
      setHeld(null);
      // The steps first, to draw; then the check, which the canvas waits for to take them.
      const h = requestCompiled(typed, undefined, asked());
      compiling.current = h;
      // Still the text asked last, and nothing typed since (a key typed makes an answer to an
      // earlier text late at once, before its own compile is asked after the pause).
      const mine = () => compiling.current === h && newest.current === typed;
      setAhead("compiling");
      const refused = (why: string) => {
        if (!mine()) return;
        settle();
        setStatus(`${why}. ${WORDS.refused}`);
        setHeld("mistake");
      };
      /** The compiler itself failed: the text is neither taken nor refused. The canvas shows the
       *  flow's own steps again, still locked: the text is asked again (`retry`). */
      const failed = (e: unknown) => {
        if (!mine()) return;
        settle();
        setStatus(WORDS.failed(stoppedSaid(e)));
        setHeld("failed");
      };
      const nothing: Synced = { graph: { nodes: [], edges: [] }, names: new Map(), toCanvas: new Map() };
      /** `compiled` laid over the canvas as it is now. */
      const over = (compiled: CompiledOk, then: (l: Laid) => void) => {
        // What the canvas stood for before: had already, but for a canvas changed by hand since.
        const before = syncedAsk();
        const go = (prev: Synced) => {
          // Typed on since, or another tab's: a later request's turn, which settles for itself.
          if (!mine()) return;
          // Still the request asked last, yet the pane no longer holds its text (it was written
          // over, or let go): nothing comes after it, so nothing is left waiting on it. Left as
          // it was, `ahead` stayed "compiling" and the canvas locked until the next key.
          if (now.current.flow.text.value !== typed) return settle();
          try {
            then(layOver(typed, compiled, prev));
          } catch (e) {
            // An error of the editor's own: nothing is left waiting on it, and it is said.
            settle();
            setStatus(WORDS.notDrawn(message(e)));
            setHeld("failed");
          }
        };
        // A canvas with no text of its own to link to (it can't be written as text) is laid over
        // whole; the compiler failing is not that, and is said.
        when(before, (s) => go(s.synced), (e) => (e instanceof CompilerFailed ? failed(e) : go(nothing)));
      };
      when(
        h,
        (compiled) => {
          if (!mine()) return;
          if (!compiled.ok) return refused(holonErrorOf(compiled).message);
          over(compiled, (l) => {
            laid.current = l;
            setAhead("checking");
            onCandidate?.(l.to === l.from ? null : { nodes: l.nodes, edges: l.edges });
          });
          const v = requestVerdict(typed, asked());
          verdict.current = v;
          when(
            v,
            (said) => {
              if (!mine()) return;
              // The same as for its steps: the pane no longer holds this text, nothing waits.
              if (now.current.flow.text.value !== typed) return settle();
              if (!said.ok) return refused(holonErrorOf(said).message);
              const done = (l: Laid) => {
                settle();
                take(l);
              };
              // As drawn, where the canvas is still the one it was laid over.
              const l = laid.current;
              if (l && l.typed === typed && l.from === now.current.key) done(l);
              else over(compiled, done);
            },
            failed,
          );
        },
        failed,
      );
    },
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [syncedAsk, take, settle],
  );

  /** Per tab: whether the text taken last was a typed one (kept with the flow as its source) when
   *  the typing on it began; `back` puts that back with the text. */
  const typedBefore = useRef(new Map<number | string, boolean>());
  const onEdit = useCallback(
    (typed: string, formatted: boolean) => {
      // The canvas is being written as text: the text takes no edit meanwhile (the editor is
      // read only then; held here too, whatever reaches it).
      if (writingNow.current || olderNow.current) return;
      const was = now.current.flow.text;
      if (!notTaken(was)) {
        // The latest tabs typed in only (as `typedTexts`): a tab closed is never asked again.
        typedBefore.current.delete(tabId);
        typedBefore.current.set(tabId, was.typed);
        if (typedBefore.current.size > 100) typedBefore.current.delete(typedBefore.current.keys().next().value!);
      }
      newest.current = typed;
      setHeld(null);
      setText((t) => ({ ...t, value: typed, typed: true }));
      setAhead((a) => a || "pause");
      if (timer.current) clearTimeout(timer.current);
      // Formatted, nothing is half typed: no pause to wait for.
      if (formatted) apply(typed);
      else timer.current = setTimeout(() => apply(typed), PAUSE_MS);
    },
    [apply, setText, tabId],
  );
  // Another tab, or View: what was typed here and not yet taken is not carried there. It stays
  // in its tab as typed, and the flow as it last compiled. Back on its tab it is asked again: it
  // is still ahead of the canvas, locked until it is taken (refused, it is said again). With the
  // pane closed too: the canvas says why it is locked.
  useEffect(() => {
    setStatus("");
    setHeld(null);
    const t = now.current.flow.text;
    if (!viewing && notTaken(t)) apply(t.value!);
    return () => {
      if (timer.current) clearTimeout(timer.current);
      timer.current = null;
      settle();
    };
    // `apply` is the same for a tab's whole stay.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [tabId, viewing, settle]);
  /** The text not taken is asked again: the way on where the compiler failed on it. */
  const retry = useCallback(() => {
    const t = now.current.flow.text;
    if (aheadNow.current === false && !writingNow.current && notTaken(t)) apply(t.value!);
  }, [apply]);

  /** The text not taken is let go: the pane holds the text taken last again, and the canvas is
   *  free. Nothing is asked of the compiler (that text is the canvas's already), so it is a way
   *  out where the compiler fails too. With the pane open the text goes back as a change of its
   *  own (TextPane's "back"): one undo there brings what was typed back, and the lock with it.
   *  Only where there is a text taken to go back to: a pane that never held one is emptied by
   *  hand. */
  const back = useCallback(() => {
    const t = now.current.flow.text;
    if (aheadNow.current !== false || writingNow.current || !notTaken(t) || t.synced === null) return;
    if (timer.current) clearTimeout(timer.current);
    timer.current = null;
    settle();
    setStatus("");
    setHeld(null);
    newest.current = t.synced;
    askText({ do: "back", text: t.synced });
    // Not known (it should be): kept as a typed one, so that nothing typed earlier is dropped at a save.
    const kept = typedBefore.current.get(tabId) ?? true;
    setText((x) => ({ ...x, value: x.synced, typed: kept }));
    // A canvas changed all the same while it was locked: its text is written again.
    if (t.key !== now.current.key) setRewrite((n) => n + 1);
  }, [settle, setText, tabId]);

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
    /** The canvas waits for what was typed (its steps, then its check). */
    behind: !viewing && (ahead === "compiling" || ahead === "checking"),
    /** The text's steps are drawn on the canvas while its check runs. */
    checking: !viewing && ahead === "checking",
    /** The pane holds typed text that is not the canvas's: the canvas can't be edited until it is taken. */
    locked: !viewing && (ahead !== false || untaken),
    /** Why the canvas is still locked once the work on the text ended: the text has a mistake,
     *  or the compiler failed on it (then `retry` asks again); null while it is worked on. */
    held: !viewing && ahead === false && untaken ? held : null,
    retry,
    /** Lets the text not taken go, for the text taken last; undefined where there is nothing to
     *  let go, or no text taken to go back to. */
    back: !viewing && ahead === false && untaken && held && text.synced !== null ? back : undefined,
    toggle,
    revealNode,
    pane: {
      text: viewing ? (viewText ?? "") : (text.value ?? ""),
      /** Takes no edit: the deployed version in view, the canvas being written as text, or a text
     *  left older than its canvas by a writing that failed. */
      readOnly: viewing || writing || older,
      /** The deployed version, in view mode. */
      deployed: viewing,
      onEdit,
      /** The compiler failed on what was typed: asks it again. */
      onRetry: !viewing && ahead === false && untaken && held === "failed" ? retry : stale && !writing ? rewriteAgain : undefined,
      /** What was typed and not taken is let go: back to the text taken last. */
      onBack: !viewing && ahead === false && untaken && held && text.synced !== null ? back : undefined,
      linked,
      onCursor,
      status: viewing ? (viewText === null && printView ? WORDS.writing : "") : ahead === "checking" ? WORDS.checking : ahead === "compiling" ? WORDS.behind : writing ? WORDS.writing : stale ? staleWhy : untaken && held && status ? `${status} ${held === "mistake" ? WORDS.heldMistake : WORDS.heldFailed}` : status,
      width,
      onWidth: setWidth,
      onClose: toggle,
    },
  };
}
