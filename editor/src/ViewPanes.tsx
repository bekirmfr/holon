// View mode's panes around the canvas of a deployed flow. The bottom pane (`b`, its frame
// BottomPane.tsx's) shows the runs and the run picked side by side (web-console-L4.md §5.4), so
// both are in sight while runs are picked, and a run double-clicked frames its nodes on the
// canvas. Left, Runs: the flow log live (every request, trigger and tick), a sortable, filterable
// run list with copy, export and compare, a capability-badge column, ↺ (go back to the run; the
// rest of its history is its page's, FlowPage.tsx), the chain's head and ● live. Right, Run: the
// run picked, in three tabs — Details (what the run read and produced), Errors when it failed, and
// Timeline (one row per node, timed by the server) with the stepper. The split between them is
// dragged and remembered. The side pane shows the selected run's
// flow state as of the current step, and the selected node: its params, and the inputs and
// outputs it had in that run (replayed, replay.ts).

import { useCallback, useEffect, useMemo, useRef, useState, type CSSProperties, type MouseEvent as ReactMouseEvent, type PointerEvent as ReactPointerEvent, type ReactNode } from "react";
import { downloadRuns, getCollectionItems, wholeRun, wholeRuns, type LogEntry, type Tally } from "./server";
import { decidedLine, decisionSaid, decisionsOf } from "./decisions";
import { answeredHead, claimNotes, field, runActions, runLabel, text } from "./runs";
import { useFlowLog } from "./useFlowLog";
import { tallyRows } from "./tallies";
import { BackButton, everything, useHistory, useRestore } from "./HistoryPane";
import { CellHistoryButton } from "./CellHistory";
import { buildTimeline, targetOf, type CodeText, type TimelineItem } from "./timeline";
import { formatValue, detectRenderer, availableRenderers, inertHtml, type RendererKind } from "./diagnostics";
import { typeLabel } from "./theme";
import type { WParam, WPort, WValue } from "./holon";
import { isCollectionCell, itemChanged, verdictSays, type CollectionAtStep, type Diagnosis, type Issue, type NodeExchange, type NodeTrace } from "./replay";
import { FAIL } from "./PrimitiveNode";
import { stepOf } from "./keymap";
import { useKeys } from "./ui/Keys";
import { useFocusTrap } from "./ui/focusTrap";
import { useBottomHeight } from "./BottomPane";
import type { Inspected } from "./holonText";
import { useNodeDocs } from "./NodeDocs";
import { WordSection } from "./InspectorText";
import { fieldMarks, type MayHere } from "./mayHere";
import { cut, formatted, Shown, shownText } from "./shown";

const small: CSSProperties = {
  font: "inherit",
  fontSize: 11,
  color: "var(--muted)",
  background: "transparent",
  border: "1px solid var(--border)",
  borderRadius: 3,
  padding: "1px 8px",
  cursor: "pointer",
};
const dim = "var(--faint)";
const ink = "var(--ink)";
const good = "var(--ok)";
const bad = "var(--bad)";
const changedBg = "var(--warn-bg)";

const time = (ms: number) => new Date(ms).toLocaleTimeString();
const show = (v: WValue | null | undefined) => (v === null || v === undefined ? "—" : formatted(v));
const us = (t: number) => (t >= 1000 ? `${(t / 1000).toFixed(2)}ms` : `${t.toFixed(0)}µs`);

/** An outbound request as one line: `GET https://… → 200`, or `→ blocked_host`. */
function exchangeLine(request: WValue, response: WValue): { line: string; ok: boolean } {
  const error = text(field(response, "error"));
  const status = text(field(response, "status"));
  const answer = error !== "" ? error : status;
  const ok = error === "" && Number(status) > 0 && Number(status) < 400;
  return { line: `${text(field(request, "method"))} ${text(field(request, "url"))} → ${answer}`, ok };
}

/** What a view-mode pane needs to know about a canvas node. */
export type ViewNode = {
  id: string;
  /** `secretSinks`: what it does with a secret that reaches it, a line each (PrimitiveNode.tsx). */
  data: { name: string; body: { kind: string }; params: WParam[]; inputs: WPort[]; outputs: WPort[]; secretSinks?: string[] };
};

/** A node's name as the panes show it: with its key, method/path or other frozen params. */
export function nodeLabel(n: ViewNode): string {
  const frozen = n.data.params.flatMap((p) => (p.kind === "Frozen" ? [p.value] : []));
  if (n.data.name === "request" && frozen.length > 0) return `request ${frozen.join(" ")}`;
  return frozen.length > 0 && frozen.join(" ").length <= 24 ? `${n.data.name} ${frozen.join(" ")}` : n.data.name;
}
function Tabs<T extends string>({
  tabs,
  tab,
  onTab,
  children,
}: {
  tabs: [T, string][];
  tab: T;
  onTab: (t: T) => void;
  children?: ReactNode;
}) {
  return (
    <div style={{ display: "flex", alignItems: "center", gap: 2, borderBottom: "1px solid var(--border)", padding: "0 8px" }}>
      {tabs.map(([t, name]) => (
        <button
          key={t}
          onClick={() => onTab(t)}
          style={{
            font: "inherit",
            fontSize: 11,
            letterSpacing: "0.04em",
            padding: "6px 10px",
            background: "transparent",
            border: "none",
            borderBottom: `2px solid ${t === tab ? "var(--accent)" : "transparent"}`,
            color: t === tab ? ink : dim,
            cursor: "pointer",
          }}
        >
          {name}
        </button>
      ))}
      <div style={{ flex: 1 }} />
      {children}
    </div>
  );
}

const paneStyle: CSSProperties = {
  fontSize: 11,
  color: "var(--muted)",
  background: "var(--bg)",
  display: "flex",
  flexDirection: "column",
  minWidth: 0,
  minHeight: 0,
  position: "relative",
};

const scroll: CSSProperties = { flex: 1, minHeight: 0, overflow: "auto", padding: 8 };

// The width of the run picked, beside the runs: dragged, and remembered in this browser.
const SPLIT_KEY = "holon.logRightWidth";
function rememberedSplit(): number | null {
  try {
    const w = Number(localStorage.getItem(SPLIT_KEY));
    return Number.isFinite(w) && w > 0 ? w : null;
  } catch {
    return null;
  }
}
const clampSplit = (w: number, total: number) => Math.max(180, Math.min(total - 200, w));

/** The step controls: back, forward, or the whole run. */
function Stepper({ step, steps, onStep }: { step: number | null; steps: number; onStep: (s: number | null) => void }) {
  if (steps === 0) return null;
  return (
    <div style={{ display: "flex", gap: 6, alignItems: "center" }}>
      <button style={small} onClick={() => onStep(step === null ? 0 : Math.max(0, step - 1))} title="step back one node">
        ◀
      </button>
      {/* The whole run is the slider's far end, past the last node. */}
      <input
        type="range"
        aria-label="step"
        min={0}
        max={steps}
        value={step ?? steps}
        onChange={(e) => {
          const s = Number(e.target.value);
          onStep(s >= steps ? null : s);
        }}
        style={{ width: 120 }}
      />
      <span style={{ minWidth: 86, textAlign: "center" }}>
        {step === null ? `all ${steps} nodes` : `node ${step + 1} of ${steps}`}
      </span>
      <button
        style={small}
        onClick={() => onStep(step === null ? 0 : step + 1 >= steps ? null : step + 1)}
        title="step forward one node"
      >
        ▶
      </button>
      <button style={{ ...small, visibility: step === null ? "hidden" : "visible" }} onClick={() => onStep(null)}>
        all
      </button>
    </div>
  );
}

export function BottomPane({
  slug,
  selected,
  onSelect,
  step,
  onStep,
  order,
  nodes,
  timings,
  exchanges,
  verdict,
  versionNote,
  listenError,
  onPickNode,
  diagnosis,
  onShowNode,
  onFitToNodes,
  onRestored,
  codeText,
  keys = true,
  onClose,
}: {
  slug: string;
  selected: LogEntry | null;
  /** Hides the pane (b); it folds to a strip along the bottom that opens it again. */
  onClose?: () => void;
  /** Whether its keys are on: off while a page covers the canvas. */
  keys?: boolean;
  onSelect: (e: LogEntry | null) => void;
  /** A version's flow as text (its unit's), for a restore's diff. */
  codeText?: CodeText;
  /** After a restore (↺ on a run): the deployment changed. */
  onRestored?: () => void;
  /** The step shown (index into `order`), or null for the whole run. */
  step: number | null;
  onStep: (step: number | null) => void;
  /** The nodes the selected run went through, in evaluation order. */
  order: string[];
  nodes: ViewNode[];
  /** When each node ran, by node id, from the server (empty when it didn't record it). */
  timings: Map<string, { start_us: number; end_us: number }>;
  /** The run's outbound requests, by the node that made each. */
  exchanges: NodeExchange[];
  /** Whether replaying the selected run reproduced what was recorded; null when not checkable. */
  verdict: boolean | null;
  /** Which version the run is shown on, when not the deployment's current one (or why it can't be). */
  versionNote?: string;
  /** Why the deployment isn't answering on its port, when it isn't: requests sent there never reach it. */
  listenError?: string;
  onPickNode: (id: string) => void;
  /** Why the selected run failed, when it did (replay.ts's diagnose). */
  diagnosis: Diagnosis | null;
  /** Bring a node into view and inspect it. */
  onShowNode: (id: string) => void;
  /** Fit the canvas to a set of nodes (double-click run). */
  onFitToNodes: (ids: string[]) => void;
}) {
  const { entries, steps, chain, tallies, error } = useFlowLog(slug);
  // The pane's height, dragged by its top edge (BottomPane.tsx), the same as in Edit.
  const { pane, onEdge } = useBottomHeight();
  // Live: always show the newest run. A tab coming back with a run selected keeps it (and its
  // step) instead: live starts only when nothing is selected.
  const [live, setLive] = useState(() => selected === null);

  const newest = entries[entries.length - 1];
  // The run live last showed: one picked elsewhere instead (a cell's history's row) stops live,
  // so it stays shown rather than the newest coming back over it.
  const followed = useRef<number | null>(null);
  useEffect(() => {
    if (!live || !newest) return;
    if (selected && followed.current !== null && selected.seq !== followed.current && selected.seq !== newest.seq) {
      setLive(false);
      return;
    }
    if (newest.seq !== selected?.seq) {
      followed.current = newest.seq;
      onSelect(newest);
    }
  }, [live, newest, selected, onSelect]);

  const pick = (e: LogEntry) => {
    setLive(false);
    // Live no longer follows: a run picked after this, even the one it followed, is a person's.
    followed.current = null;
    onSelect(e);
  };
  // Stepping through the run, and the runs before and after it, from the keys (keymap.ts).
  const runBeside = (by: -1 | 1) => {
    if (!selected) return false;
    const there = by < 0 ? entries.filter((e) => e.seq < selected.seq).pop() : entries.find((e) => e.seq > selected.seq);
    if (!there) return false;
    pick(there);
  };
  const stepBy = (by: -1 | 1) => (order.length === 0 ? false : onStep(stepOf(step, order.length, by)));
  useKeys(
    "view",
    {
    j: () => stepBy(1),
    ArrowRight: () => stepBy(1),
    k: () => stepBy(-1),
    ArrowLeft: () => stepBy(-1),
    Home: () => (order.length === 0 ? false : onStep(0)),
    End: () => (order.length === 0 ? false : onStep(null)),
    ",": () => runBeside(-1),
    ".": () => runBeside(1),
    },
    { enabled: keys },
  );

  const [chainNote, setChainNote] = useState("");
  const copyHead = () =>
    navigator.clipboard.writeText(chain.head).then(
      () => setChainNote("head copied"),
      () => setChainNote(chain.head),
    );
  const exportChainRuns = () =>
    downloadRuns(slug).then(
      () => setChainNote(`saved ${slug}-runs.json · check it anywhere: holon verify ${slug}-runs.json`),
      (e: unknown) => setChainNote(e instanceof Error ? e.message : String(e)),
    );

  return (
    <div ref={pane} className="nodrag nowheel hl-view__bottom" style={paneStyle} role="region" aria-label="run">
      <div className="hl-view__edge" onPointerDown={onEdge} title="drag to resize" />
      <div className="hl-bottom__head">
        <span className="hl-view__title">
          Runs<span className="hl-bottom__count">{entries.length}</span>
          <kbd className="hl-pane-key" aria-hidden="true">
            b
          </kbd>
        </span>
        <div className="hl-view__said">
          {selected && (
            <span style={{ color: ink }}>
              #{selected.seq} · {runLabel(selected)} · session {selected.session}
            </span>
          )}
          {verdict !== null && (
            <span style={{ color: verdict ? good : bad }}>
              {verdict ? "✓ replay reproduces the run" : "✗ replay differs from the run"}
            </span>
          )}
          {versionNote && <span style={{ color: dim }}>{versionNote}</span>}
        </div>
        {onClose && (
          <button className="hl-panel-header__btn" onClick={onClose} title="hide the bottom pane (b)" aria-label="hide the bottom pane">
            ×
          </button>
        )}
      </div>
      {error && <div style={{ color: bad, padding: "4px 8px" }}>{error}</div>}
      {steps && (
        <div className="hl-flow__note" role="note" aria-label="steps" style={{ padding: "4px 8px" }}>
          {steps}
        </div>
      )}
      {listenError && (
        <div className="hl-view__not-listening" style={{ color: bad, padding: "4px 8px" }}>
          ✗ not answering: {listenError}. Requests sent to that port reach whatever holds it, not this
          deployment; free the port, then deploy again.
        </div>
      )}
      <LogTab
        open={pick}
        entries={entries}
        tallies={tallies}
        selected={selected}
        slug={slug}
        order={order}
        nodes={nodes}
        timings={timings}
        exchanges={exchanges}
        step={step}
        onStep={onStep}
        onPickNode={onPickNode}
        issues={diagnosis?.issues ?? new Map()}
        diagnosis={diagnosis ?? null}
        onShowNode={onShowNode}
        onFitToNodes={onFitToNodes}
        onRestored={onRestored}
        codeText={codeText}
        tools={
          <>
            {chain.head && (
              <div className="hl-view__chain" style={{ display: "contents" }}>
                {chain.breaks.length > 0 ? (
                  <span style={{ color: bad }} title="these runs don't follow the run before them in the log file">
                    ✗ chain breaks at run {chain.breaks.join(", ")}: changed outside holon
                  </span>
                ) : (
                  <span style={{ color: dim }} title="each run names the hash of the one before it">chain unbroken</span>
                )}
                <span style={{ color: dim }}>head <span style={{ color: ink }} title={chain.head}>{chain.head.slice(0, 12)}</span></span>
                <button style={small} onClick={copyHead} title="copy the head: what a witness holds, and what holon verify --head checks">copy</button>
                <button style={small} onClick={exportChainRuns} title="save the runs and the units they ran, for holon verify">export runs</button>
                {chainNote && <span style={{ color: dim }}>{chainNote}</span>}
              </div>
            )}
            <button
              style={{ ...small, color: live ? "var(--accent-ink)" : "var(--muted)", background: live ? good : "transparent" }}
              onClick={() => setLive(!live)}
              title="follow the newest run as it happens"
            >
              ● live
            </button>
          </>
        }
      />
    </div>
  );
}

type SortKey = "seq" | "time" | "session" | "label" | "status" | "duration";
type FilterableCol = "session" | "label" | "actions" | "status";

function LogTab({
  open,
  tools,
  entries,
  tallies,
  selected,
  slug,
  order,
  nodes,
  timings,
  exchanges,
  step,
  onStep,
  onPickNode,
  issues,
  diagnosis,
  onShowNode,
  onFitToNodes,
  onRestored,
  codeText,
}: {
  /** A run picked in the list: it is shown beside it. */
  open: (e: LogEntry) => void;
  /** The list's own buttons, at the end of its bar: the chain, and ● live. */
  tools: ReactNode;
  onRestored?: () => void;
  codeText?: CodeText;
  entries: LogEntry[];
  /** Its unrecorded handlers' runs, counted: a row each above the runs. */
  tallies: Record<string, Tally>;
  selected: LogEntry | null;
  slug: string;
  order: string[];
  nodes: ViewNode[];
  timings: Map<string, { start_us: number; end_us: number }>;
  exchanges: NodeExchange[];
  step: number | null;
  onStep: (s: number | null) => void;
  onPickNode: (id: string) => void;
  issues: Map<string, Issue>;
  diagnosis: Diagnosis | null;
  onShowNode: (id: string) => void;
  onFitToNodes: (ids: string[]) => void;
}) {
  const [filter, setFilter] = useState("");
  const [sortBy, setSortBy] = useState<SortKey>("seq");
  const [sortDir, setSortDir] = useState<"asc" | "desc">("desc");
  const [rightTab, setRightTab] = useState<"details" | "errors" | "timeline">("details");
  const [rightWidth, setRightWidth] = useState<number | null>(rememberedSplit);
  const container = useRef<HTMLDivElement>(null);
  // The divider between the runs and the run picked, dragged: the run's width, kept once let go.
  const onDivider = (ev: ReactPointerEvent<HTMLDivElement>) => {
    ev.preventDefault();
    const total = container.current?.getBoundingClientRect().width ?? 600;
    const startX = ev.clientX;
    const startW = rightWidth ?? total * 0.45;
    let last = startW;
    const move = (m: PointerEvent) => {
      last = clampSplit(startW + startX - m.clientX, total);
      setRightWidth(last);
    };
    const up = () => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
      try {
        localStorage.setItem(SPLIT_KEY, String(Math.round(last)));
      } catch {
        // Not remembered, then.
      }
    };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
  };
  const [selectedSeqs, setSelectedSeqs] = useState<Set<number>>(new Set());
  const [compareRuns, setCompareRuns] = useState<[LogEntry, LogEntry] | null>(null);

  // The history, for what ↺ on a run goes back to: the timeline of its runs, versions and events.
  const history = useHistory(slug);
  const currentUnit = history.versions.find((v) => v.current)?.unit;
  const timeline = useMemo(() => buildTimeline(entries, history.events, history.versions), [entries, history.events, history.versions]);
  const byKey = useMemo(() => new Map(timeline.map((item, i) => [item.key, i])), [timeline]);
  const targetFor = useCallback((item: TimelineItem) => targetOf(timeline, byKey.get(item.key) ?? 0, currentUnit), [timeline, byKey, currentUnit]);
  const refreshHistory = history.refresh;
  const restoreDone = useCallback(() => {
    refreshHistory();
    onRestored?.();
  }, [refreshHistory, onRestored]);
  const restorer = useRestore(slug, restoreDone, history.versions, codeText);

  // A failed run opens on why; one that only held effects keeps the tab it was on (its tab is
  // there, "Not made").
  useEffect(() => {
    if (diagnosis?.failed) setRightTab("errors");
    else if (!diagnosis) setRightTab((t) => (t === "errors" ? "details" : t));
  }, [selected?.seq]);

  const fitPendingSeq = useRef<number | null>(null);
  useEffect(() => {
    const seq = fitPendingSeq.current;
    if (seq !== null && selected?.seq === seq && order.length > 0) {
      fitPendingSeq.current = null;
      onFitToNodes(order);
    }
  }, [selected, order, onFitToNodes]);

  const [colFilter, setColFilter] = useState<Partial<Record<FilterableCol, Set<string>>>>({});
  const [openFilter, setOpenFilter] = useState<FilterableCol | null>(null);
  
  const allColValues = useMemo<Record<FilterableCol, string[]>>(() => ({
    session: [...new Set(entries.map((e) => `s${e.session}`))].sort(),
    label: [...new Set(entries.map((e) => runLabel(e)))].sort(),
    actions: [...new Set(entries.flatMap((e) => { const a = runActions(e); return a.length === 0 ? [""] : a.map((x) => x.label); }))].sort(),
    status: [...new Set(entries.map((e) => (e.status !== null ? String(e.status) : "")))].sort(),
  }), [entries]);

  const toggleSort = (key: SortKey) => {
    if (sortBy === key) setSortDir((d) => (d === "asc" ? "desc" : "asc"));
    else { setSortBy(key); setSortDir("desc"); }
  };

  const filt = filter.toLowerCase();
  const filtered = entries.filter((e) => {
    if (filt && !(
      String(e.seq).includes(filt) ||
      runLabel(e).toLowerCase().includes(filt) ||
      (e.url ?? "").toLowerCase().includes(filt) ||
      String(e.session).includes(filt) ||
      (e.status !== null && String(e.status).includes(filt)) ||
      (e.error ?? "").toLowerCase().includes(filt)
    )) return false;
    if (colFilter.session !== undefined) { if (!colFilter.session.has(`s${e.session}`)) return false; }
    if (colFilter.label !== undefined) { if (!colFilter.label.has(runLabel(e))) return false; }
    if (colFilter.status !== undefined) { const v = e.status !== null ? String(e.status) : ""; if (!colFilter.status.has(v)) return false; }
    if (colFilter.actions !== undefined) { const acts = runActions(e); const eVals = acts.length === 0 ? [""] : acts.map((a) => a.label); if (!eVals.some((v) => colFilter.actions!.has(v))) return false; }
    return true;
  });
  const sorted = [...filtered].sort((a, b) => {
    let cmp = 0;
    if (sortBy === "seq") cmp = a.seq - b.seq;
    else if (sortBy === "time") cmp = a.at_ms - b.at_ms;
    else if (sortBy === "session") cmp = a.session - b.session;
    else if (sortBy === "label") cmp = runLabel(a).localeCompare(runLabel(b));
    else if (sortBy === "status") cmp = (a.status ?? -1) - (b.status ?? -1);
    else if (sortBy === "duration") cmp = a.duration_ms - b.duration_ms;
    return sortDir === "asc" ? cmp : -cmp;
  });

  // A run copied, exported or compared is the whole run, read by its seq: the list's are brief
  // (useFlowLog), their values cut.
  const copyRun = (e: LogEntry, ev: ReactMouseEvent) => {
    ev.stopPropagation();
    void wholeRun(slug, e).then((w) => navigator.clipboard.writeText(JSON.stringify(w ?? e, null, 2))).catch(() => {});
  };
  const exportRun = async (brief: LogEntry, ev: ReactMouseEvent) => {
    ev.stopPropagation();
    const e = (await wholeRun(slug, brief).catch(() => null)) ?? brief;
    const blob = new Blob([JSON.stringify(e, null, 2)], { type: "application/json" });
    const url = URL.createObjectURL(blob);
    const a = document.createElement("a");
    a.href = url;
    a.download = `run-${e.seq}.json`;
    a.click();
    URL.revokeObjectURL(url);
  };

  const allVisibleSelected = sorted.length > 0 && sorted.every((e) => selectedSeqs.has(e.seq));
  const toggleAllVisible = () => {
    if (allVisibleSelected) setSelectedSeqs((prev) => { const n = new Set(prev); sorted.forEach((e) => n.delete(e.seq)); return n; });
    else setSelectedSeqs((prev) => { const n = new Set(prev); sorted.forEach((e) => n.add(e.seq)); return n; });
  };
  const copySelected = () => {
    void wholeRuns(slug, entries.filter((e) => selectedSeqs.has(e.seq)))
      .then((runs) => navigator.clipboard.writeText(JSON.stringify(runs, null, 2)))
      .catch(() => {});
  };
  const exportSelected = async () => {
    const runs = await wholeRuns(slug, entries.filter((e) => selectedSeqs.has(e.seq))).catch(() => null);
    if (!runs) return;
    const seqs = [...selectedSeqs].sort((a, b) => a - b);
    const blob = new Blob([JSON.stringify(runs, null, 2)], { type: "application/json" });
    const url = URL.createObjectURL(blob);
    const a = document.createElement("a"); a.href = url; a.download = `runs-${seqs.join("-")}.json`; a.click(); URL.revokeObjectURL(url);
  };
  const openCompare = () => {
    const seqs = [...selectedSeqs].sort((a, b) => a - b);
    const runA = entries.find((e) => e.seq === seqs[0]);
    const runB = entries.find((e) => e.seq === seqs[1]);
    if (runA && runB)
      void wholeRuns(slug, [runA, runB]).then(
        (whole) => whole.length === 2 && setCompareRuns([whole[0], whole[1]]),
        () => {},
      );
  };

  useEffect(() => {
    if (!openFilter) return;
    const close = () => setOpenFilter(null);
    document.addEventListener("mousedown", close);
    return () => document.removeEventListener("mousedown", close);
  }, [openFilter]);

  const SortHeader = ({ k, label, w }: { k: SortKey; label: string; w?: number }) => (
    <span
      onClick={() => toggleSort(k)}
      style={{ width: w, cursor: "pointer", userSelect: "none", color: sortBy === k ? ink : dim, flexShrink: 0 }}
      title={`sort by ${label}`}
    >
      {label}{sortBy === k ? (sortDir === "asc" ? " ▲" : " ▼") : ""}
    </span>
  );

  const FilterDropdown = ({ col, vals }: { col: FilterableCol; vals: string[] }) => {
    const current = colFilter[col];
    const isChecked = (v: string) => !current || current.has(v);
    const allSelected = !current;
    const toggle = (val: string) =>
      setColFilter((prev) => {
        const all = allColValues[col];
        const prevSet = prev[col] ?? new Set(all);
        const next = new Set(prevSet);
        if (next.has(val)) next.delete(val); else next.add(val);
        const updated = { ...prev };
        if (next.size >= all.length) { delete updated[col]; return updated; }
        updated[col] = next;
        return updated;
      });
    const selectAll = () =>
      setColFilter((prev) => {
        if (!prev[col]) { return { ...prev, [col]: new Set<string>() }; }
        const u = { ...prev }; delete u[col]; return u;
      });
    return (
      <div
        onMouseDown={(e) => e.stopPropagation()}
        onClick={(e) => e.stopPropagation()}
        style={{ position: "absolute", top: "100%", left: 0, zIndex: 50, background: "var(--surface-2)", border: "1px solid var(--border)", borderRadius: 3, padding: "2px 0", minWidth: 110, maxHeight: 200, overflowY: "auto", boxShadow: "0 4px 12px rgba(0,0,0,0.5)", fontSize: 10 }}
      >
        <label style={{ display: "flex", gap: 5, padding: "2px 8px", cursor: "pointer", color: ink, alignItems: "center" }}>
          <input type="checkbox" checked={allSelected} onChange={selectAll} style={{ accentColor: "var(--accent)" }} />
          (Select All)
        </label>
        <div style={{ borderBottom: "1px solid var(--border)", margin: "2px 0" }} />
        {vals.map((v) => (
          <label key={v || "__empty__"} style={{ display: "flex", gap: 5, padding: "2px 8px", cursor: "pointer", color: v === "" ? dim : ink, alignItems: "center" }}>
            <input type="checkbox" checked={isChecked(v)} onChange={() => toggle(v)} style={{ accentColor: "var(--accent)" }} />
            {v === "" ? "(empty)" : v}
          </label>
        ))}
      </div>
    );
  };

  const ColHeader = ({ sk, label, col, w, flex1 }: { sk?: SortKey; label: string; col: FilterableCol; w?: number; flex1?: boolean }) => {
    const active = !!(colFilter[col]?.size);
    const open = openFilter === col;
    return (
      <span style={{ width: flex1 ? undefined : w, flex: flex1 ? 1 : undefined, minWidth: flex1 ? 0 : undefined, display: "flex", alignItems: "center", position: "relative", flexShrink: flex1 ? 1 : 0 }}>
        {sk ? (
          <span onClick={() => toggleSort(sk)} style={{ flex: 1, cursor: "pointer", userSelect: "none", color: sortBy === sk ? ink : dim, overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap", minWidth: 0 }} title={`sort by ${label}`}>
            {label}{sortBy === sk ? (sortDir === "asc" ? " ▲" : " ▼") : ""}
          </span>
        ) : (
          <span style={{ flex: 1, color: dim, overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap", minWidth: 0 }}>{label}</span>
        )}
        <button onMouseDown={(e) => e.stopPropagation()} onClick={(ev) => { ev.stopPropagation(); setOpenFilter(open ? null : col); }} style={{ font: "inherit", fontSize: 8, background: "transparent", border: "none", color: active ? "var(--accent)" : dim, cursor: "pointer", padding: 0, flexShrink: 0, lineHeight: 1 }} title={`filter by ${label}`}>
          {active ? "◆" : "▾"}
        </button>
        {open && <FilterDropdown col={col} vals={allColValues[col]} />}
      </span>
    );
  };

  const rightStyle: CSSProperties = rightWidth !== null ? { width: rightWidth, flex: "0 0 auto" } : { flex: "1 1 45%" };
  return (
    <>
    <div ref={container} className="hl-view__split">
      {/* Runs: the filter bar, its tools, and the runs. */}
      <div role="region" aria-label="Runs" className="hl-view__panel hl-view__runs" style={{ flex: rightWidth !== null ? "1 1 0" : "1 1 55%" }}>
        <div style={{ display: "flex", flexWrap: "wrap", gap: 6, alignItems: "center", padding: "3px 8px", borderBottom: "1px solid var(--border)", flexShrink: 0 }}>
          <input
            placeholder="filter runs…"
            value={filter}
            onChange={(e) => setFilter(e.target.value)}
            style={{ ...small, background: "var(--surface-2)", color: ink, width: 160 }}
          />
          {filter && <span style={{ color: dim }}>{filtered.length} of {entries.length}</span>}
          <span style={{ flex: 1 }} />
          {selectedSeqs.size > 0 && (
            <>
              <span style={{ color: dim, fontSize: 10 }}>{selectedSeqs.size} selected</span>
              <button style={{ ...small, padding: "0 5px" }} title="copy selected runs as JSON" onClick={copySelected}>⎘</button>
              <button style={{ ...small, padding: "0 5px" }} title="export selected runs as JSON" onClick={exportSelected}>↓</button>
              {selectedSeqs.size === 2 && (
                <button style={{ ...small, padding: "0 5px" }} title="compare selected runs" onClick={openCompare}>⇔</button>
              )}
              <button style={{ ...small, padding: "0 4px" }} title="clear selection" onClick={() => setSelectedSeqs(new Set())}>×</button>
            </>
          )}
          {tools}
        </div>
        {restorer.modal}
        {restorer.note && (
          <div className="hl-history__note" style={{ color: restorer.note.ok ? good : bad, padding: "3px 8px", borderBottom: "1px solid var(--border)", flexShrink: 0 }}>
            {restorer.note.text}
          </div>
        )}
        <div style={{ display: "flex", flexDirection: "column", flex: 1, minHeight: 0 }}>
          <div style={{ display: "flex", gap: 10, padding: "2px 6px", borderBottom: "1px solid var(--border)", fontSize: 10, flexShrink: 0 }}>
            <input type="checkbox" checked={allVisibleSelected} onChange={toggleAllVisible} style={{ width: 12, cursor: "pointer", accentColor: "var(--accent)", flexShrink: 0 }} title={allVisibleSelected ? "deselect all visible" : "select all visible"} />
            <SortHeader k="seq" label="#" w={30} />
            <SortHeader k="time" label="time" w={84} />
            <ColHeader sk="session" label="s" col="session" w={22} />
            <ColHeader sk="label" label="route / action" col="label" flex1 />
            <ColHeader label="actions" col="actions" w={56} />
            <ColHeader sk="status" label="st" col="status" w={26} />
            <SortHeader k="duration" label="ms" w={52} />
            <span style={{ width: 64, flexShrink: 0 }} />
          </div>
          <div style={{ flex: 1, minHeight: 0, overflowY: "auto", padding: "0 0 8px" }}>
            {tallyRows(tallies).map((t) => (
              <div
                key={t.label}
                className="hl-view__tally"
                style={{ display: "flex", gap: 10, padding: "2px 6px", color: dim, borderBottom: "1px solid var(--border)" }}
                title="this handler's line says unrecorded: its runs are counted, not logged, failed or not, so they can't be replayed or explained; make it lazy for a while to see why one fails"
              >
                <span style={{ color: ink }}>{t.label}</span>
                <span>not recorded</span>
                <span>{t.line}</span>
              </div>
            ))}
            {sorted.length === 0 && tallyRows(tallies).length === 0 && (
              <div style={{ padding: 8, color: dim }}>
                {entries.length === 0 ? "no runs yet: send it a request" : "no runs match the filter"}
              </div>
            )}
            {sorted.map((e) => {
              const acts = runActions(e);
              return (
                <div
                  key={e.seq}
                  onClick={() => open(e)}
                  onDoubleClick={() => {
                    if (order.length > 0 && selected?.seq === e.seq) onFitToNodes(order);
                    else fitPendingSeq.current = e.seq;
                  }}
                  style={{
                    display: "flex",
                    gap: 10,
                    padding: "2px 6px",
                    cursor: "pointer",
                    borderRadius: 3,
                    background: selectedSeqs.has(e.seq) ? "var(--surface-2)" : e.seq === selected?.seq ? "var(--surface)" : "transparent",
                    alignItems: "center",
                  }}
                >
                  <input
                    type="checkbox"
                    checked={selectedSeqs.has(e.seq)}
                    onChange={() => {}}
                    onClick={(ev) => { ev.stopPropagation(); setSelectedSeqs((prev) => { const n = new Set(prev); if (n.has(e.seq)) n.delete(e.seq); else n.add(e.seq); return n; }); }}
                    style={{ width: 12, cursor: "pointer", accentColor: "var(--accent)", flexShrink: 0 }}
                  />
                  <span style={{ color: dim, width: 30, textAlign: "right", flexShrink: 0 }}>#{e.seq}</span>
                  <span style={{ color: dim, width: 84, whiteSpace: "nowrap", flexShrink: 0 }}>{time(e.at_ms)}</span>
                  <span style={{ color: dim, width: 22, flexShrink: 0 }}>s{e.session}</span>
                  <span style={{ flex: 1, color: ink, overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap", minWidth: 0 }}>
                    {runLabel(e)}
                    {e.url && e.route ? <span style={{ color: dim }}> · <Shown text={e.url} /></span> : null}
                  </span>
                  <span style={{ width: 56, display: "flex", gap: 3, alignItems: "center", flexShrink: 0, overflow: "hidden" }}>
                    {acts.map((a) => (
                      <span key={a.label} title={a.title} style={{ color: a.color, fontSize: 9, letterSpacing: "0.02em" }}>{a.label}</span>
                    ))}
                    {e.error && <span style={{ color: bad, fontSize: 9 }}>err</span>}
                    {(e.parked ?? []).length > 0 && <span style={{ color: "var(--warn)", fontSize: 9 }} title="waiting for an approval or an event">⏸</span>}
                  </span>
                  <span style={{ color: e.status !== null && e.status < 400 ? good : bad, width: 26, flexShrink: 0 }}>
                    {e.status ?? ""}
                  </span>
                  <span style={{ color: dim, width: 52, textAlign: "right", flexShrink: 0 }}>{e.duration_ms.toFixed(2)}</span>
                  <span style={{ display: "flex", gap: 2, width: 64, flexShrink: 0 }}>
                    <button style={{ ...small, padding: "0px 4px", fontSize: 10 }} title="copy run as JSON" onClick={(ev) => copyRun(e, ev)}>⎘</button>
                    <button style={{ ...small, padding: "0px 4px", fontSize: 10 }} title="download run as JSON" onClick={(ev) => exportRun(e, ev)}>↓</button>
                    {byKey.has(`r${e.seq}`) && (() => {
                      const target = targetFor(timeline[byKey.get(`r${e.seq}`)!]);
                      return <BackButton target={target} busy={restorer.busy} onBack={() => restorer.restore(target, everything(target))} />;
                    })()}
                  </span>
                </div>
              );
            })}
          </div>
        </div>
      </div>
      <div className="hl-view__divider" onPointerDown={onDivider} title="drag to resize" />
      {/* Run: Details | Errors | Timeline, and the stepper. */}
      <div role="region" aria-label="Run" className="hl-view__panel" style={rightStyle}>
          <Tabs
            tabs={[
              ["details", "Details"],
              ...(diagnosis ? [["errors", diagnosis.failed ? "Errors" : "Not made"] as ["errors", string]] : []),
              ["timeline", "Timeline"],
            ]}
            tab={rightTab}
            onTab={setRightTab}
          >
            {rightTab === "timeline" && <Stepper step={step} steps={order.length} onStep={onStep} />}
          </Tabs>
          {rightTab === "details" ? (
            <div style={{ ...scroll, display: "flex", flexDirection: "column", gap: 4 }}>
              {selected ? (
                <>
                  {selected.url && (
                    <div style={{ color: ink }}><Shown text={`${selected.method ?? ""} ${selected.url}`} /></div>
                  )}
                  {selected.request && <Field name="request" value={formatted(selected.request)} rawValue={selected.request} />}
                  {selected.sourced.map(([cap, v]) => (
                    <Field key={cap} name={cap.toLowerCase()} value={formatted(v)} rawValue={v} />
                  ))}
                  {selected.performed.map((p, i) => (
                    <Field key={i} name={`did ${p.capability}`} value={formatted(p.payload)} rawValue={p.payload} />
                  ))}
                  {selected.response_body !== null && (
                    <Field name={answeredHead(selected.status)} value={selected.response_body || "(empty)"} rawValue={selected.response_body ? { type: "Text" as const, value: selected.response_body } : undefined} />
                  )}
                  {selected.error && <Field name="error" value={selected.error} color={bad} />}
                  {(selected.rounds ?? []).map((r, i) =>
                    r.exchanges.map((x, j) => {
                      const { line, ok } = exchangeLine(x.request, x.response);
                      return (
                        <Field key={`${i}-${j}`} name={`round ${i + 1} · ${us(x.end_us - x.start_us)}`} value={line} color={ok ? ink : bad} />
                      );
                    }),
                  )}
                  {(selected.reads ?? []).map((r, i) => (
                    <Field key={`r${i}`} name="read" value={`${formatted(r.request)} → ${r.answer ? formatted(r.answer) : "nothing"}`} />
                  ))}
                  {(selected.retries ?? 0) > 0 && (
                    <Field name="ran again" value={`${selected.retries}× — what it read changed before it could commit, so it ran again from the new state`} color="var(--warn)" />
                  )}
                  {(selected.parked ?? []).length > 0 && (
                    <Field name="waiting at" value={(selected.parked ?? []).join(", ")} color="var(--warn)" />
                  )}
                  {Object.entries(selected.events ?? {}).map(([name, v]) => {
                    // An approval's decision, said: who approved, or who declined and why; then
                    // each step's decision, a line each, with the binding that let it.
                    const decided = decisionSaid(v);
                    if (decided === null) return <Field key={name} name={`event ${name}`} value={formatted(v)} rawValue={v} />;
                    return [
                      <Field key={name} name={`approval ${name}`} value={decided} rawValue={v} />,
                      ...decisionsOf(v).map((d, i) => (
                        <Field key={`${name}:${i}`} name={d.approved ? "✓" : "✗"} value={decidedLine(d, (s) => new Date(s * 1000).toLocaleString())} color={dim} />
                      )),
                    ];
                  })}
                  {selected.run_id && (
                    <Field name="run" value={`${selected.run_id.slice(0, 16)}… · grant ${(selected.grant ?? "").slice(0, 12)}…`} color={dim} />
                  )}
                </>
              ) : (
                <div>select a run</div>
              )}
            </div>
          ) : rightTab === "errors" && diagnosis ? (
            <div style={{ ...scroll, display: "flex", flexDirection: "column", gap: 6 }}>
              <span style={{ color: diagnosis.failed ? FAIL : "var(--warn-ink)" }}>{diagnosis.summary}</span>
              {diagnosis.failed && diagnosis.origins.length === 0 && <span style={{ color: dim }}>no node on the canvas stopped the run</span>}
              {diagnosis.origins.map((id) => {
                const n = nodes.find((x) => x.id === id);
                const lbl = n ? nodeLabel(n) : id;
                return (
                  <span key={id} style={{ display: "flex", gap: 8, alignItems: "baseline" }}>
                    <span>failed at <b>{lbl}</b>: {diagnosis.issues.get(id)?.reason}</span>
                    <button style={{ ...small, color: FAIL, borderColor: FAIL }} onClick={() => onShowNode(id)} title="show it on the canvas">show</button>
                  </span>
                );
              })}
              {/* Each effect the run held and didn't make, as the server noted it: by the node
                  that would have made it, or with none (refused, withheld). */}
              {diagnosis.held.map((h, i) => (
                <span key={`held:${i}`} data-held style={{ display: "flex", gap: 8, alignItems: "baseline" }}>
                  <span>
                    not made: <b>{h.effect}</b>: {h.reason}
                  </span>
                  {h.id !== null && (
                    <button style={{ ...small, color: "var(--warn-ink)", borderColor: "var(--warn)" }} onClick={() => onShowNode(h.id!)} title="show it on the canvas">
                      show
                    </button>
                  )}
                </span>
              ))}
            </div>
          ) : (
            <TimelineTab
              run={selected}
              order={order}
              nodes={nodes}
              timings={timings}
              exchanges={exchanges}
              step={step}
              onStep={onStep}
              onPickNode={onPickNode}
              onShowNode={onShowNode}
              issues={issues}
            />
          )}
      </div>
    </div>
    {compareRuns && <CompareModal a={compareRuns[0]} b={compareRuns[1]} onClose={() => setCompareRuns(null)} />}
    </>
  );
}

/** A name and its value, the value cut (shown.tsx): ⤢ opens it whole, as it always does for a
 *  value, and for any text cut too. */
function Field({ name, value, color, rawValue }: { name: string; value: string; color?: string; rawValue?: WValue }) {
  const [modalOpen, setModalOpen] = useState(false);
  const whole: WValue | null = rawValue ?? (cut(value).rest > 0 ? { type: "Text", value } : null);
  return (
    <div style={{ display: "flex", gap: 8 }}>
      {/* A long name (a hash used as a key) wraps within its share instead of crowding out the value. */}
      <span style={{ color: dim, minWidth: 90, maxWidth: "40%", flexShrink: 0, overflowWrap: "anywhere" }}>{name}</span>
      <span style={{ color: color ?? ink, overflowWrap: "anywhere", whiteSpace: "pre-wrap", flex: 1, minWidth: 0 }}>
        <Shown text={value} />
      </span>
      {whole != null && (
        <button onClick={() => setModalOpen(true)} style={{ ...small, padding: "0px 4px", fontSize: 10, lineHeight: 1.4, flexShrink: 0 }} title="view value">⤢</button>
      )}
      {modalOpen && whole != null && <ValueModal value={whole} portName={name} onClose={() => setModalOpen(false)} />}
    </div>
  );
}

/** A value's text cut (shown.tsx), and ⤢ to see it whole when it was: for the places beside the
 *  view mode's panes that show a run's values (a run's page, the flow's state). `whole` is the
 *  value the text was written from; a text alone opens as itself. */
export function ShownWhole({ text, whole, name }: { text: string; whole?: WValue | null; name: string }) {
  const [open, setOpen] = useState(false);
  if (cut(text).rest === 0) return <>{text}</>;
  const value: WValue = whole ?? { type: "Text", value: text };
  return (
    <>
      <Shown text={text} />{" "}
      <button onClick={() => setOpen(true)} style={{ ...small, padding: "0px 4px", fontSize: 10, lineHeight: 1.4 }} title="view value">
        ⤢
      </button>
      {open && <ValueModal value={value} portName={name} onClose={() => setOpen(false)} />}
    </>
  );
}

type RunSection = { key: string; value: string; color?: string; rawValue?: WValue };

function runSectionsForCompare(e: LogEntry): RunSection[] {
  const s: RunSection[] = [];
  if (e.url) s.push({ key: shownText(`${e.method ?? "GET"} ${e.url}`), value: "" });
  if (e.request) s.push({ key: "request", value: formatted(e.request), rawValue: e.request });
  for (const [cap, v] of e.sourced) s.push({ key: cap.toLowerCase(), value: formatted(v), rawValue: v });
  for (const p of e.performed) s.push({ key: `did ${p.capability.toLowerCase()}`, value: formatted(p.payload), rawValue: p.payload });
  if (e.response_body !== null) s.push({ key: "answered", value: `${e.status == null ? "" : `${e.status}: `}${e.response_body || "(empty)"}`, rawValue: e.response_body ? { type: "Text" as const, value: e.response_body } : undefined });
  if (e.error) s.push({ key: "error", value: e.error, color: bad });
  const rounds = e.rounds ?? [];
  if (rounds.length > 0) {
    const lines = rounds.flatMap((r, i) => r.exchanges.map((x) => { const { line } = exchangeLine(x.request, x.response); return `round ${i + 1}: ${line}`; }));
    s.push({ key: "rounds", value: lines.join("\n") });
  }
  const reads = e.reads ?? [];
  if (reads.length > 0) {
    const lines = reads.map((r) => `${formatted(r.request)} → ${r.answer ? formatted(r.answer) : "nothing"}`);
    s.push({ key: "read", value: lines.join("\n") });
  }
  if ((e.retries ?? 0) > 0) s.push({ key: "ran again", value: `${e.retries}×`, color: "var(--warn)" });
  if ((e.parked ?? []).length > 0) s.push({ key: "waiting at", value: (e.parked ?? []).join(", "), color: "var(--warn)" });
  for (const [name, v] of Object.entries(e.events ?? {})) s.push({ key: `event ${name}`, value: formatted(v), rawValue: v });
  if (e.run_id) s.push({ key: "run", value: `${e.run_id.slice(0, 16)}… · grant ${(e.grant ?? "").slice(0, 12)}…`, color: dim });
  return s;
}

function CompareModal({ a, b, onClose }: { a: LogEntry; b: LogEntry; onClose: () => void }) {
  const [viewValue, setViewValue] = useState<{ value: WValue; name: string } | null>(null);
  useEffect(() => {
    const fn = (e: KeyboardEvent) => { if (e.key === "Escape") { if (viewValue) setViewValue(null); else onClose(); } };
    window.addEventListener("keydown", fn);
    return () => window.removeEventListener("keydown", fn);
  }, [onClose, viewValue]);

  const sa = runSectionsForCompare(a);
  const sb = runSectionsForCompare(b);
  const mapA = new Map(sa.map((s) => [s.key, s]));
  const mapB = new Map(sb.map((s) => [s.key, s]));
  const allKeys: string[] = [];
  const seen = new Set<string>();
  for (const s of [...sa, ...sb]) if (!seen.has(s.key)) { seen.add(s.key); allKeys.push(s.key); }

  return (
    <div
      style={{ position: "fixed", inset: 0, zIndex: 200, background: "var(--overlay)", display: "flex", alignItems: "center", justifyContent: "center" }}
      onClick={onClose}
    >
      <div
        style={{ background: "var(--surface-2)", border: "1px solid var(--border)", borderRadius: 6, width: "min(96vw, 1100px)", maxHeight: "85vh", display: "flex", flexDirection: "column", overflow: "hidden" }}
        onClick={(e) => e.stopPropagation()}
      >
        <div style={{ display: "flex", alignItems: "center", padding: "8px 14px", borderBottom: "1px solid var(--border)", flexShrink: 0, gap: 8 }}>
          <span style={{ color: ink, fontWeight: 600 }}>Compare runs</span>
          <span style={{ flex: 1 }} />
          <button onClick={onClose} style={{ background: "transparent", border: "none", color: dim, cursor: "pointer", fontSize: 16, padding: "0 4px", lineHeight: 1 }} title="close">×</button>
        </div>
        <div style={{ display: "grid", gridTemplateColumns: "1fr 110px 1fr", borderBottom: "1px solid var(--border)", padding: "5px 14px", flexShrink: 0, gap: 8, fontSize: 11 }}>
          <span style={{ color: ink, fontWeight: 600 }}>#{a.seq} · {time(a.at_ms)} · {runLabel(a)}</span>
          <span />
          <span style={{ color: ink, fontWeight: 600 }}>#{b.seq} · {time(b.at_ms)} · {runLabel(b)}</span>
        </div>
        {viewValue && <ValueModal value={viewValue.value} portName={viewValue.name} onClose={() => setViewValue(null)} />}
        <div style={{ overflowY: "auto", flex: 1, padding: "4px 0" }}>
          {allKeys.map((key) => {
            const rowA = mapA.get(key);
            const rowB = mapB.get(key);
            const bothPresent = !!(rowA && rowB);
            const identical = bothPresent && rowA!.value === rowB!.value;
            const keyColor = !bothPresent ? dim : identical ? "var(--accent)" : "var(--warn)";
            return (
              <div key={key} style={{ display: "grid", gridTemplateColumns: "1fr 110px 1fr", padding: "4px 14px", gap: 8, borderBottom: "1px solid color-mix(in srgb, var(--border) 13%, transparent)", alignItems: "start" }}>
                <div style={{ color: rowA?.color ?? (rowA ? ink : dim), fontSize: 12, fontFamily: "var(--mono)", whiteSpace: "pre-wrap", wordBreak: "break-word", minHeight: 16, display: "flex", alignItems: "flex-start", gap: 4 }}>
                  <span style={{ flex: 1 }}>{rowA?.value !== undefined ? (rowA.value ? <Shown text={rowA.value} /> : <span style={{ color: dim }}>—</span>) : <span style={{ color: dim }}>—</span>}</span>
                  {rowA?.rawValue && <button onClick={(e) => { e.stopPropagation(); setViewValue({ value: rowA!.rawValue!, name: `${key} · run #${a.seq}` }); }} style={{ ...small, padding: "0px 4px", fontSize: 9, flexShrink: 0, lineHeight: 1.4 }} title="view value">⤢</button>}
                </div>
                <div style={{ color: keyColor, fontSize: 10, textAlign: "center", paddingTop: 3, fontWeight: bothPresent ? 600 : 400, wordBreak: "break-word" }}>{key}</div>
                <div style={{ color: rowB?.color ?? (rowB ? ink : dim), fontSize: 12, fontFamily: "var(--mono)", whiteSpace: "pre-wrap", wordBreak: "break-word", minHeight: 16, display: "flex", alignItems: "flex-start", gap: 4 }}>
                  <span style={{ flex: 1 }}>{rowB?.value !== undefined ? (rowB.value ? <Shown text={rowB.value} /> : <span style={{ color: dim }}>—</span>) : <span style={{ color: dim }}>—</span>}</span>
                  {rowB?.rawValue && <button onClick={(e) => { e.stopPropagation(); setViewValue({ value: rowB!.rawValue!, name: `${key} · run #${b.seq}` }); }} style={{ ...small, padding: "0px 4px", fontSize: 9, flexShrink: 0, lineHeight: 1.4 }} title="view value">⤢</button>}
                </div>
              </div>
            );
          })}
        </div>
      </div>
    </div>
  );
}

/**
 * The selected run as a timeline: one row per node, in the order it was evaluated, with a bar
 * for when it ran (the server's timings). Without timings (an older server, a node it doesn't
 * time) a row gets an even slot by its place in the order.
 */
function TimelineTab({
  run,
  order,
  nodes,
  timings,
  exchanges,
  step,
  onStep,
  onPickNode,
  onShowNode,
  issues,
}: {
  run: LogEntry | null;
  /** The nodes in the order the run evaluated them: the steps. */
  order: string[];
  nodes: ViewNode[];
  timings: Map<string, { start_us: number; end_us: number }>;
  exchanges: NodeExchange[];
  step: number | null;
  onStep: (s: number | null) => void;
  onPickNode: (id: string) => void;
  onShowNode: (id: string) => void;
  /** Each node's part in a failed run. */
  issues: Map<string, Issue>;
}) {
  const [sort, setSort] = useState<"executed" | "slowest">("executed");
  if (!run) return <div style={scroll}>select a run</div>;
  if (order.length === 0) return <div style={scroll}>this run touched no node on the canvas</div>;
  const timed = timings.size > 0;
  // One scale for the steps and the requests between rounds.
  const span = timed
    ? Math.max(...[...timings.values()].map((t) => t.end_us), ...exchanges.map((x) => x.end_us), 1)
    : order.length;
  const ticks = timed ? [0, span / 2, span] : [];
  // Rows keep their step number (their place in the run) however they are listed.
  const took = (id: string) => {
    const t = timings.get(id);
    return t ? t.end_us - t.start_us : -1;
  };
  const rows = order.map((id, i) => ({ id, i }));
  if (sort === "slowest") rows.sort((a, b) => took(b.id) - took(a.id));
  return (
    <div style={scroll}>
      <div style={{ display: "flex", gap: 6, alignItems: "center", color: dim, marginBottom: 4 }}>
        list
        {(
          [
            ["executed", "in the order they ran"],
            ["slowest", "slowest first"],
          ] as const
        ).map(([key, text]) => (
          <button
            key={key}
            style={{ ...small, color: sort === key ? "var(--accent-ink)" : "var(--muted)", background: sort === key ? "var(--accent)" : "transparent" }}
            onClick={() => setSort(key)}
          >
            {text}
          </button>
        ))}
      </div>
      <div style={{ display: "flex", gap: 8, color: dim, marginBottom: 4 }}>
        <span style={{ width: 22 }} />
        <span style={{ width: 170 }}>node</span>
        <div style={{ flex: 1, position: "relative", height: 14 }}>
          {timed ? (
            ticks.map((t, i) => (
              <span
                key={i}
                style={{
                  position: "absolute",
                  left: `${(t / span) * 100}%`,
                  transform: i === 0 ? "none" : i === ticks.length - 1 ? "translateX(-100%)" : "translateX(-50%)",
                }}
              >
                {us(t)}
              </span>
            ))
          ) : (
            <span>evaluation order (no timings recorded)</span>
          )}
        </div>
        <span style={{ width: 60, textAlign: "right" }}>took</span>
      </div>
      {rows.map(({ id, i }) => {
        const n = nodes.find((x) => x.id === id);
        const issue = issues.get(id);
        const t = timings.get(id);
        const [from, to] = t ? [t.start_us, t.end_us] : timed ? [0, 0] : [i, i + 1];
        const active = step === i;
        const done = step === null || i < step;
        const writes = n?.data.name === "store_write";
        return (
          <div
            key={id}
            onClick={() => {
              onStep(i);
              onPickNode(id);
            }}
            onDoubleClick={() => onShowNode(id)}
            style={{
              display: "flex",
              gap: 8,
              alignItems: "center",
              padding: "2px 0",
              cursor: "pointer",
              background: active ? "var(--surface)" : "transparent",
              borderRadius: 3,
            }}
          >
            <span style={{ width: 22, textAlign: "right", color: issue?.role === "origin" ? FAIL : dim }}>
              {issue?.role === "origin" ? "✗" : i + 1}
            </span>
            <span
              style={{
                width: 170,
                color: issue?.role === "origin" ? FAIL : issue?.role === "held" ? "var(--warn-ink)" : issue ? "var(--bad-ink)" : done || active ? ink : dim,
                overflow: "hidden",
                textOverflow: "ellipsis",
                whiteSpace: "nowrap",
              }}
              title={(n ? nodeLabel(n) : id) + (issue ? ` · ${issue.reason}` : "")}
            >
              {n ? nodeLabel(n) : id}
              {writes && <span style={{ color: "var(--warn)" }}> ✎</span>}
              {issue?.role === "starved" && <span> · didn't get its input</span>}
              {issue?.role === "held" && <span> · not made</span>}
            </span>
            <div style={{ flex: 1, position: "relative", height: 10, background: "var(--surface-2)", borderRadius: 2 }}>
              {(t || !timed) && (
                <div
                  style={{
                    position: "absolute",
                    left: `${(from / span) * 100}%`,
                    width: `max(2px, ${((to - from) / span) * 100}%)`,
                    top: 0,
                    bottom: 0,
                    borderRadius: 2,
                    background: issue?.role === "origin"
                      ? FAIL
                      : active
                        ? "var(--accent)"
                        : writes
                          ? "var(--warn)"
                          : done
                            ? "var(--accent)"
                            : "var(--border-strong)",
                  }}
                />
              )}
            </div>
            <span style={{ width: 60, textAlign: "right", color: dim }}>{t ? us(t.end_us - t.start_us) : "—"}</span>
          </div>
        );
      })}
      {timed && exchanges.length > 0 && (
        <div style={{ color: dim, margin: "6px 0 2px" }}>outbound requests, performed between rounds</div>
      )}
      {timed &&
        exchanges.map((x, i) => {
          const { line, ok } = exchangeLine(x.request, x.response);
          return (
            <div
              key={`x${i}`}
              onClick={() => onPickNode(x.id)}
              style={{ display: "flex", gap: 8, alignItems: "center", padding: "2px 0", cursor: "pointer" }}
              title={shownText(line)}
            >
              <span style={{ width: 22, textAlign: "right", color: dim }}>↗</span>
              <span style={{ width: 170, color: ok ? ink : bad, overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
                round {x.round + 1} · <Shown text={line} />
              </span>
              <div style={{ flex: 1, position: "relative", height: 10, background: "var(--surface-2)", borderRadius: 2 }}>
                <div
                  style={{
                    position: "absolute",
                    left: `${(x.start_us / span) * 100}%`,
                    width: `max(2px, ${((x.end_us - x.start_us) / span) * 100}%)`,
                    top: 0,
                    bottom: 0,
                    borderRadius: 2,
                    background: ok ? "var(--db)" : bad,
                  }}
                />
              </div>
              <span style={{ width: 60, textAlign: "right", color: dim }}>{us(x.end_us - x.start_us)}</span>
            </div>
          );
        })}
      <div style={{ color: dim, marginTop: 6 }}>
        whole run {run.duration_ms.toFixed(2)}ms · ✎ writes state (committed when the run finishes)
        {exchanges.length > 0 ? " · steps shown from the final round" : ""}
      </div>
    </div>
  );
}

/** What the Inspector shows of a run, in view mode: the flow state as of the step it is at. */
export type InspectorRun = {
  slug: string;
  run: LogEntry | null;
  step: number | null;
  order: string[];
  /** The state with the writes up to `step` applied, and the keys they changed. */
  stateAfter: Record<string, WValue>;
  changed: string[];
  /** The collections the run touched, as of `step` (replay.ts's collectionsAtStep). */
  collections: CollectionAtStep[];
  /** What the node computed in this run. */
  trace: NodeTrace | undefined;
  /** Why it didn't run, when it is in the run's group but a choice didn't need it. */
  notRun?: string;
  timing: { start_us: number; end_us: number } | undefined;
  /** For a holon: its own nodes, as the run went (null for any other node). */
  inside: InsideStep[] | null;
  /** Open another run of the deployment in view mode, by its seq: a cell's history's rows. */
  openRun?: (seq: number) => void;
  /** Whether replaying the run reproduced what it recorded; null when not checkable. */
  verdict?: boolean | null;
  /** The run is on a version whose canvas isn't shown, so it isn't checked. */
  otherVersion?: boolean;
};

type InspectorTab = "node" | "state" | "record";

/**
 * The Inspector, on the canvas's right in both modes: the selected node (its docs, params and
 * ports, and in view mode what it computed in the run), what its unit is made of, and in view
 * mode the flow state. `unit` is the selected node's unit hash, for the unit tab; `run` is
 * there only in view mode. Folds to a strip, remembered per browser.
 */
export function Inspector({
  node,
  unit,
  run,
  source,
  open,
  onOpen,
  word = null,
  onManual,
  onSample,
  may = null,
  statements = null,
}: {
  node: ViewNode | null;
  unit: ReactNode;
  run: InspectorRun | null;
  /** Edit mode: what the node lets the flow do (mayHere.ts), null when not worked out. */
  may?: MayHere[] | null;
  /** The name at the text's cursor: its hover, the forms it is written in and a sample's lines. */
  word?: Inspected | null;
  /** Open the language reference the forms come from. */
  onManual?: () => void;
  /** Open the sample an example comes from, as an unsaved copy. */
  onSample?: (name: string) => void;
  /** The node's line in the flow as text (holonText.ts), when the flow prints. */
  source?: { line: number; text: string } | null;
  /** At the Statements level, what the cursor is on (InspectorText.tsx), in place of the node's
   *  sections. */
  statements?: ReactNode;
  open: boolean;
  onOpen: (open: boolean) => void;
}) {
  const [picked, setTab] = useState<InspectorTab>("node");
  const tab = picked !== "node" && !run ? "node" : picked;
  // View mode: the state as of the step shown, and the run as the log keeps it.
  const tabs: [InspectorTab, string][] = [
    ["node", statements ? "At the cursor" : "Node"],
    ...(run
      ? ([
          ["state", run.step === null ? "State after the run" : `State at step ${run.step + 1}`],
          ["record", "Record"],
        ] as [InspectorTab, string][])
      : []),
  ];
  if (!open) {
    return (
      <div className="nodrag nowheel hl-inspector hl-inspector--closed" style={paneStyle}>
        <button className="hl-inspector__fold" onClick={() => onOpen(true)} title="open the Inspector" aria-label="open the Inspector">
          ‹ Inspector
          <kbd className="hl-pane-key" aria-hidden="true">
            i
          </kbd>
        </button>
      </div>
    );
  }
  return (
    <div className="nodrag nowheel hl-inspector" style={paneStyle} role="complementary" aria-label="Inspector">
      <div className="hl-panel-header">
        <span className="hl-panel-header__title hl-panel-header__title--keyed">inspector</span>
        <kbd className="hl-pane-key" aria-hidden="true">
          i
        </kbd>
        <span style={{ flex: 1 }} />
        <button className="hl-panel-header__btn" onClick={() => onOpen(false)} title="fold the Inspector away" aria-label="fold the Inspector">›</button>
      </div>
      <Tabs tabs={tabs} tab={tab} onTab={setTab} />
      <div style={{ ...scroll, display: "flex", flexDirection: "column", gap: 6 }}>
        {tab === "state" && run ? (
          <StateTab slug={run.slug} run={run.run} step={run.step} order={run.order} after={run.stateAfter} changed={run.changed} collections={run.collections} onOpenRun={run.openRun} />
        ) : tab === "record" && run ? (
          <RecordTab slug={run.slug} run={run.run} verdict={run.verdict ?? null} otherVersion={run.otherVersion ?? false} />
        ) : statements ? (
          // In View runs, the node picked below what the cursor is on: what it computed.
          <>
            {statements}
            {run && node && <ComponentTab node={node} run={run} source={source ?? null} may={null} />}
          </>
        ) : (
          <>
            {word && <WordSection word={word} onManual={onManual} onSample={onSample} />}
            <ComponentTab node={node} run={run} source={source ?? null} may={run ? null : may} />
            {node && unit && <Section title="unit">{unit}</Section>}
          </>
        )}
      </div>
    </div>
  );
}

/** View mode's Record tab (gaps-web.md G24): the run as the log keeps it, chained to the one
 *  before it, and whether replaying it gave what it recorded. Its page checks it offline. */
function RecordTab({ slug, run, verdict, otherVersion }: { slug: string; run: LogEntry | null; verdict: boolean | null; otherVersion: boolean }) {
  if (!run) return <div>select a run</div>;
  const secrets = Object.entries(run.secrets ?? {});
  return (
    <>
      <Section title={`run ${run.seq}, on record`}>
        <Field name="run id" value={run.run_id || "—"} />
        <Field name="before it" value={run.prev ? run.prev : "nothing: the first in the log"} />
        {run.unit && <Field name="version" value={run.unit} />}
        {run.grant && <Field name="grant" value={run.grant} />}
        {run.nonce && <Field name="nonce" value={run.nonce} />}
        {secrets.map(([name, mark]) => (
          <Field key={name} name={`secret ${name}`} value={mark} />
        ))}
      </Section>
      <Section title="replayed">
        <div style={{ color: verdict === null ? dim : verdict ? "var(--ok)" : FAIL }}>
          {verdictSays(verdict, otherVersion)}
        </div>
      </Section>
      <Section title="claims">
        <Claims run={run} />
      </Section>
      <a href={`#${slug}.run-${run.seq}`} style={{ color: "var(--accent)", textDecoration: "none" }}>
        its page, to check it offline ›
      </a>
    </>
  );
}

/** The Record tab's Claims (web-console-L4.md §5.5, key-claims-L4.md): whether the run held each
 *  key it read before calling out until it was done, and for how long (the log's `held_ms`); one
 *  it waited for another run to let go, or was turned away over. */
export function Claims({ run }: { run: LogEntry }) {
  const notes = claimNotes(run);
  if (notes.length === 0) return <div style={{ color: dim }}>none: it held no key it read while calling out</div>;
  const color = { ok: "var(--ok)", again: "var(--warn)", busy: FAIL };
  return (
    <ul className="hl-claims" aria-label="claims">
      {notes.map((n, i) => (
        <li key={i} style={{ color: color[n.tone] }}>
          {n.said}
        </li>
      ))}
    </ul>
  );
}

function Section({ title, children }: { title: string; children: ReactNode }) {
  return (
    <div style={{ display: "flex", flexDirection: "column", gap: 3 }}>
      <div style={{ color: dim, letterSpacing: "0.06em", textTransform: "uppercase", fontSize: 10 }}>{title}</div>
      {children}
    </div>
  );
}

function StateTab({
  slug,
  run,
  step,
  order,
  after,
  changed,
  collections,
  onOpenRun,
}: {
  slug: string;
  run: LogEntry | null;
  step: number | null;
  order: string[];
  after: Record<string, WValue>;
  changed: string[];
  collections: CollectionAtStep[];
  onOpenRun?: (seq: number) => void;
}) {
  const [modalOpen, setModalOpen] = useState(false);
  if (!run) return <div>select a run</div>;
  const before = run.state_before;
  const allKeys = [...new Set([...Object.keys(before), ...Object.keys(after)])].filter((k) => !isCollectionCell(k)).sort();
  const changedKeys = allKeys.filter((k) => changed.includes(k));
  const unchangedCount = allKeys.length - changedKeys.length;
  const items = collections.reduce((n, c) => n + c.items.filter(itemChanged).length, 0);
  const counted = [
    changedKeys.length > 0 ? `${changedKeys.length} key${changedKeys.length === 1 ? "" : "s"}` : "",
    items > 0 ? `${items} item${items === 1 ? "" : "s"}` : "",
  ].filter(Boolean);
  const changedCollections = collections.filter((c) => c.items.some(itemChanged));
  return (
    <>
      <div style={{ display: "flex", alignItems: "baseline", gap: 6 }}>
        <div style={{ color: dim, flex: 1, fontSize: 11 }}>
          {step === null ? `after the whole run (${order.length} nodes)` : `after node ${step + 1} of ${order.length}`}
          {counted.length > 0 ? ` · ${counted.join(" and ")} changed` : " · no change"}
        </div>
        <button onClick={() => setModalOpen(true)} style={{ ...small, padding: "0px 4px", fontSize: 10, lineHeight: 1.4, flexShrink: 0 }} title="view full state">⤢</button>
      </div>
      {allKeys.length === 0 && collections.length === 0 && <div>no state: nothing read or written</div>}
      {changedKeys.map((k) => (
        <div key={k} style={{ border: "1px solid var(--border)", borderRadius: 3, padding: 6, background: changedBg }}>
          <div style={{ color: "var(--warn)", marginBottom: 2, display: "flex", gap: 6, alignItems: "baseline" }}>
            <span style={{ flex: 1 }}>{k} · changed</span>
            <CellHistoryButton slug={slug} name={k} onOpenRun={onOpenRun} />
          </div>
          <Field name="before" value={show(before[k])} rawValue={before[k]} />
          <Field name="after" value={show(after[k])} color="var(--warn)" rawValue={after[k]} />
        </div>
      ))}
      {changedCollections.map((c) => (
        <CollectionBox key={c.name} slug={slug} c={c} compact onOpenRun={onOpenRun} />
      ))}
      {counted.length === 0 && unchangedCount > 0 && (
        <div style={{ color: dim, fontSize: 11 }}>{unchangedCount} key{unchangedCount === 1 ? "" : "s"} · no change · <span style={{ cursor: "pointer", color: "var(--muted)" }} onClick={() => setModalOpen(true)}>view full state ▸</span></div>
      )}
      {counted.length > 0 && unchangedCount > 0 && (
        <div style={{ color: dim, fontSize: 11 }}>{unchangedCount} key{unchangedCount === 1 ? "" : "s"} unchanged · <span style={{ cursor: "pointer", color: "var(--muted)" }} onClick={() => setModalOpen(true)}>view full state ▸</span></div>
      )}
      {modalOpen && (
        <StateModal slug={slug} run={run} step={step} order={order} after={after} changed={changed} collections={collections} onOpenRun={onOpenRun} onClose={() => setModalOpen(false)} />
      )}
    </>
  );
}

function StateModal({
  slug,
  run,
  step,
  order,
  after,
  changed,
  collections,
  onOpenRun,
  onClose,
}: {
  slug: string;
  run: LogEntry;
  step: number | null;
  order: string[];
  after: Record<string, WValue>;
  changed: string[];
  collections: CollectionAtStep[];
  onOpenRun?: (seq: number) => void;
  onClose: () => void;
}) {
  const [viewValue, setViewValue] = useState<{ value: WValue; name: string } | null>(null);
  const PAGE = 25;
  const [page, setPage] = useState(0);
  useEffect(() => {
    const fn = (e: KeyboardEvent) => { if (e.key === "Escape") { if (viewValue) setViewValue(null); else onClose(); } };
    window.addEventListener("keydown", fn);
    return () => window.removeEventListener("keydown", fn);
  }, [onClose, viewValue]);

  const before = run.state_before;
  const allKeys = [...new Set([...Object.keys(before), ...Object.keys(after)])].filter((k) => !isCollectionCell(k)).sort();
  const pageCount = Math.max(1, Math.ceil(allKeys.length / PAGE));
  const pageKeys = allKeys.slice(page * PAGE, (page + 1) * PAGE);
  const cell: CSSProperties = { padding: "5px 8px", fontSize: 11, borderBottom: "1px solid var(--surface)", verticalAlign: "top" as const };
  const vBtn = (v: WValue | undefined | null, name: string) =>
    v ? <button onClick={(e) => { e.stopPropagation(); setViewValue({ value: v, name }); }} style={{ ...small, padding: "0px 4px", fontSize: 9, lineHeight: 1.4, flexShrink: 0 }} title="view value">&#x2922;</button> : null;

  return (
    <div
      style={{ position: "fixed", inset: 0, zIndex: 200, background: "var(--overlay)", display: "flex", alignItems: "center", justifyContent: "center" }}
      onClick={onClose}
    >
      <div
        style={{ background: "var(--surface-2)", border: "1px solid var(--border)", borderRadius: 6, width: "min(96vw, 860px)", maxHeight: "85vh", display: "flex", flexDirection: "column", overflow: "hidden" }}
        onClick={(e) => e.stopPropagation()}
      >
        <div style={{ display: "flex", alignItems: "center", padding: "8px 14px", borderBottom: "1px solid var(--border)", flexShrink: 0, gap: 8 }}>
          <span style={{ color: ink, fontWeight: 600 }}>Full state</span>
          <span style={{ color: dim, fontSize: 11 }}>{step === null ? `after the whole run (${order.length} nodes)` : `after node ${step + 1} of ${order.length}`}</span>
          <span style={{ flex: 1 }} />
          {allKeys.length > PAGE && (
            <span style={{ color: dim, fontSize: 11, display: "flex", alignItems: "center", gap: 4 }}>
              <button onClick={() => setPage((p) => Math.max(0, p - 1))} disabled={page === 0} style={{ ...small, padding: "0 5px" }}>&#x2039;</button>
              {page + 1} / {pageCount}
              <button onClick={() => setPage((p) => Math.min(pageCount - 1, p + 1))} disabled={page === pageCount - 1} style={{ ...small, padding: "0 5px" }}>&#x203a;</button>
            </span>
          )}
          <button onClick={onClose} style={{ background: "transparent", border: "none", color: dim, cursor: "pointer", fontSize: 16, padding: "0 4px", lineHeight: 1 }} title="close">&#xD7;</button>
        </div>
        <div style={{ ...scroll, display: "flex", flexDirection: "column" }}>
          {allKeys.length === 0 && collections.length === 0 && <div style={{ color: dim, padding: 14 }}>no state: nothing read or written</div>}
          {allKeys.length > 0 && (
            <table style={{ width: "100%", borderCollapse: "collapse", tableLayout: "fixed" }}>
              <colgroup>
                <col style={{ width: "180px" }} />
                <col />
                <col />
              </colgroup>
              <thead>
                <tr style={{ background: "var(--bg)", position: "sticky", top: 0, zIndex: 1 }}>
                  <th style={{ ...cell, color: dim, fontWeight: 400, textAlign: "left", fontSize: 10 }}>
                    key {allKeys.length > PAGE && <span style={{ color: "var(--faintest)" }}>({page * PAGE + 1}&ndash;{Math.min((page + 1) * PAGE, allKeys.length)} of {allKeys.length})</span>}
                  </th>
                  <th style={{ ...cell, color: dim, fontWeight: 400, textAlign: "left", fontSize: 10 }}>before</th>
                  <th style={{ ...cell, color: dim, fontWeight: 400, textAlign: "left", fontSize: 10 }}>after</th>
                </tr>
              </thead>
              <tbody>
                {pageKeys.map((k) => {
                  const moved = changed.includes(k);
                  const bg = moved ? changedBg : "transparent";
                  const beforeVal = before[k];
                  const afterVal = after[k];
                  return (
                    <tr key={k} style={{ background: bg }}>
                      <td style={{ ...cell, color: moved ? "var(--warn)" : ink, fontFamily: "var(--mono)", overflowWrap: "anywhere" }}>
                        <div style={{ display: "flex", gap: 4, alignItems: "flex-start" }}>
                          <span style={{ flex: 1 }}>{k}</span>
                          <CellHistoryButton slug={slug} name={k} onOpenRun={onOpenRun} />
                        </div>
                      </td>
                      <td style={{ ...cell }}>
                        <div style={{ display: "flex", gap: 4, alignItems: "flex-start" }}>
                          <span style={{ color: ink, flex: 1, fontFamily: "var(--mono)", overflowWrap: "anywhere", whiteSpace: "pre-wrap" }}><Shown text={show(beforeVal)} /></span>
                          {vBtn(beforeVal, k + " · before")}
                        </div>
                      </td>
                      <td style={{ ...cell }}>
                        {moved ? (
                          <div style={{ display: "flex", gap: 4, alignItems: "flex-start" }}>
                            <span style={{ color: "var(--warn)", flex: 1, fontFamily: "var(--mono)", overflowWrap: "anywhere", whiteSpace: "pre-wrap" }}><Shown text={show(afterVal)} /></span>
                            {vBtn(afterVal, k + " · after")}
                          </div>
                        ) : (
                          <span style={{ color: dim }}>&#x2014;</span>
                        )}
                      </td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          )}
          {collections.length > 0 && (
            <div style={{ display: "flex", flexDirection: "column", gap: 6, padding: "10px 14px" }}>
              {collections.map((c) => (
                <CollectionBox key={c.name} slug={slug} c={c} onOpenRun={onOpenRun} />
              ))}
            </div>
          )}
          <div style={{ color: dim, fontSize: 11, padding: "6px 14px 10px" }}>writes are committed when the run finishes: the next run reads "after".</div>
        </div>
      </div>
      {viewValue && <ValueModal value={viewValue.value} portName={viewValue.name} onClose={() => setViewValue(null)} />}
    </div>
  );
}

function CollectionBox({ slug, c, compact = false, onOpenRun }: { slug: string; c: CollectionAtStep; compact?: boolean; onOpenRun?: (seq: number) => void }) {
  const [fetched, setFetched] = useState<Record<string, WValue | null>>({});
  const [all, setAll] = useState<{ items: [string, WValue][]; next: string | null; pageNum: number; cursors: (string | null)[] } | null>(null);
  const [error, setError] = useState("");
  const unread = c.items.filter((i) => i.before === undefined).map((i) => i.key);
  const unreadKey = unread.join("\x00");
  useEffect(() => {
    if (!c.root) return;
    for (const key of unreadKey ? unreadKey.split("\x00") : []) {
      getCollectionItems(slug, c.name, { root: c.root, key })
        .then((r) => setFetched((f) => ({ ...f, [key]: r.items[0]?.[1] ?? null })))
        .catch(() => setFetched((f) => ({ ...f, [key]: null })));
    }
  }, [slug, c.name, c.root, unreadKey]);
  useEffect(() => setAll(null), [c.root]);
  const fetchPage = (cursor: string | null, pageNum: number, cursors: (string | null)[]) => {
    setError("");
    getCollectionItems(slug, c.name, { root: c.root, after: cursor, limit: 20 })
      .then((r) => setAll({ items: r.items, next: r.next ?? null, pageNum, cursors }))
      .catch((e: unknown) => setError(e instanceof Error ? e.message : String(e)));
  };
  const changedItems = c.items.filter(itemChanged).length;
  return (
    <div style={{ border: "1px solid var(--border)", borderRadius: 3, padding: 6, background: changedItems > 0 ? changedBg : "transparent" }}>
      <div style={{ color: changedItems > 0 ? "var(--warn)" : ink, marginBottom: 2, display: "flex", gap: 6, alignItems: "baseline" }} title={c.root ? `root ${c.root}` : "no items before this run"}>
        <span style={{ flex: 1 }}>
          {c.name}
          <span style={{ color: dim }}> · collection</span>
          {changedItems > 0 ? ` · ${changedItems} item${changedItems === 1 ? "" : "s"} changed` : ""}
        </span>
        <CellHistoryButton slug={slug} name={c.name} collection onOpenRun={onOpenRun} />
      </div>
      {c.items.map((i) => {
        // An empty collection before the run (no root) had nothing: no need to ask.
        const before = i.before !== undefined ? i.before : c.root ? fetched[i.key] : null;
        const moved = itemChanged(i);
        const was = before === undefined ? "…" : before === null ? "(none)" : show(before);
        return (
          <div key={i.key} style={{ display: "flex", gap: 4, alignItems: "baseline" }}>
            <div style={{ flex: 1, minWidth: 0 }}>
              <Field name={i.key} value={i.after === undefined ? `${was} · read` : `${was} → ${i.after === null ? "(deleted)" : show(i.after)}`} color={moved ? "var(--warn)" : undefined} />
            </div>
            <CellHistoryButton slug={slug} name={c.name} item={i.key} onOpenRun={onOpenRun} />
          </div>
        );
      })}
      {c.listed.map((l, n) => (
        <div key={`l${n}`} style={{ color: dim }}>
          listed {l.count} item{l.count === 1 ? "" : "s"}
          {l.prefix ? ` starting "${l.prefix}"` : ""}
          {l.after ? ` after "${l.after}"` : ""}
        </div>
      ))}
      {c.items.length === 0 && c.listed.length === 0 && <div style={{ color: dim }}>not read or written by this run</div>}
      {c.root && !compact && (
        <div style={{ marginTop: 4 }}>
          {all === null ? (
            <span style={{ cursor: "pointer", color: "var(--muted)" }} onClick={() => fetchPage(null, 1, [null])} title="every item, as this run found the collection">
              show all ▸
            </span>
          ) : (
            <>
              <div style={{ color: dim, marginBottom: 2 }}>as the run found it – page {all.pageNum}:</div>
              {all.items.map(([k, v]) => (
                <Field key={k} name={k} value={show(v)} />
              ))}
              {all.items.length === 0 && <div style={{ color: dim }}>empty</div>}
              <span style={{ display: "flex", gap: 8, alignItems: "center", marginTop: 4 }}>
                <button disabled={all.pageNum === 1} onClick={() => fetchPage(all.cursors[all.pageNum - 2], all.pageNum - 1, all.cursors)} style={{ ...small, padding: "0 5px" }}>‹</button>
                <span style={{ color: dim, fontSize: 11 }}>page {all.pageNum}</span>
                <button disabled={!all.next} onClick={() => all.next && fetchPage(all.next, all.pageNum + 1, [...all.cursors, all.next])} style={{ ...small, padding: "0 5px" }}>›</button>
                <span style={{ cursor: "pointer", color: dim, marginLeft: 4, fontSize: 11 }} onClick={() => setAll(null)}>hide</span>
              </span>
            </>
          )}
          {error && <div style={{ color: bad }}>{error}</div>}
        </div>
      )}
    </div>
  );
}

/** One node inside a holon, as a run went: what it is, what it produced, how long it took. */
export type InsideStep = { label: string; outputs: (WValue | null)[] | null; us: number };

function ComponentTab({
  node,
  run,
  source,
  may,
}: {
  node: ViewNode | null;
  run: InspectorRun | null;
  source: { line: number; text: string } | null;
  may: MayHere[] | null;
}) {
  const describe = useNodeDocs();
  if (!node) return <div>{run ? "click a node on the canvas, or step through the run" : "select a node on the canvas"}</div>;
  const { trace, timing, inside, notRun } = run ?? { trace: undefined, timing: undefined, inside: null, notRun: undefined };
  const { data } = node;
  const doc = describe(data as Parameters<typeof describe>[0]);
  const kind = data.body.kind === "Template" ? "template" : data.body.kind === "Composite" ? "composite" : "primitive";
  return (
    <>
      <div style={{ color: ink, fontSize: 12 }}>{nodeLabel(node)}</div>
      {doc && <div style={{ color: "var(--muted)", whiteSpace: "normal", lineHeight: 1.45 }}>{doc}</div>}
      <div style={{ color: dim }}>
        {kind}
        {timing ? ` · ran ${us(timing.start_us)} → ${us(timing.end_us)} (${us(timing.end_us - timing.start_us)})` : ""}
        {run && !trace && !notRun ? " · not part of this run" : ""}
      </div>
      {notRun && <div style={{ color: dim }}>↷ {notRun}</div>}
      {may && (
        <Section title="it may here">
          {may.length === 0 && <div style={{ color: dim }}>nothing outside the flow: it only computes</div>}
          {may.map((m) => (
            <div key={m.item} style={{ color: "var(--body)", whiteSpace: "normal" }} title={m.item}>
              {m.said}
              {m.isNew && <span style={{ color: "var(--warn)" }}> · new: needs approval</span>}
            </div>
          ))}
        </Section>
      )}
      {!run && (data.secretSinks ?? []).length > 0 && (
        <Section title="secrets">
          {data.secretSinks!.map((line) => (
            <div key={line} style={{ color: "var(--body)", whiteSpace: "normal" }}>
              ◆ {line}
            </div>
          ))}
        </Section>
      )}
      {source && (
        <Section title={`as text, line ${source.line}`}>
          <div
            className="hl-inspector__source"
            style={{ color: "var(--body)", fontFamily: "ui-monospace, Menlo, Consolas, monospace", whiteSpace: "pre-wrap", wordBreak: "break-word" }}
            title="the flow as the language writes it (.holon.ts): this node is part of this line"
          >
            {source.text.trim()}
          </div>
        </Section>
      )}
      {trace?.issue && (
        <div style={{ color: trace.issue.role === "origin" ? FAIL : trace.issue.role === "held" ? "var(--warn-ink)" : "var(--bad-ink)" }}>
          {trace.issue.role === "origin" ? "✗ failed here: " : trace.issue.role === "held" ? "⊘ " : "↯ "}
          {trace.issue.reason}
        </div>
      )}
      {trace?.recorded && (
        <div style={{ color: dim }}>outputs as the run recorded them: an input is a secret or token, or it reads from outside within itself, which replay never has</div>
      )}
      {trace?.placeholder && (
        <div style={{ color: "var(--warn)" }}>
          recomputed from a secret's or token's placeholder (the log has no record): may differ from the run
        </div>
      )}
      {data.params.length > 0 && (
        <Section title="params">
          {data.params.map((p) => {
            // A field the manifest names is a permission's (or a secret's): changing it asks again.
            const marks = may && p.kind === "Frozen" ? fieldMarks(p.value, may.map((m) => m.item)) : null;
            const mark = marks?.secret ? " · a secret" : marks?.permission ? " · a permission" : "";
            return <Field key={p.name} name={p.name + mark} value={p.kind === "Frozen" ? p.value : `open → ${p.bind}`} />;
          })}
        </Section>
      )}
      {inside && (
        <Section title="inside, as the run went">
          {inside.length === 0 && <div style={{ color: dim }}>this run's log doesn't go inside (logged before it did)</div>}
          {inside.map((st, i) => (
            <Field
              key={i}
              name={st.label}
              value={st.outputs === null ? "(not kept)" : st.outputs.map((o) => (o === null ? "—" : formatted(o))).join(" · ") + `  ${us(st.us)}`}
            />
          ))}
        </Section>
      )}
      <Section title="inputs">
        {data.inputs.length === 0 && <div>none</div>}
        {data.inputs.map((p, i) => (
          <Port key={p.name} port={p} value={trace?.inputs[i]} ran={!!trace} />
        ))}
      </Section>
      <Section title="outputs">
        {data.outputs.map((p, i) => (
          <Port key={p.name} port={p} value={trace?.outputs[i]} ran={!!trace} />
        ))}
      </Section>
    </>
  );
}

const RENDERER_LABELS: Record<RendererKind, string> = {
  raw: "Raw", text: "Text", json: "JSON", html: "HTML",
  markdown: "Markdown", image: "Image", audio: "Audio",
  table: "Table", record: "Key-value",
};

function MarkdownView({ text }: { text: string }) {
  const ref = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    el.innerHTML = "";
    const parts = text.split(/```[a-z]*\n?/);
    parts.forEach((part, idx) => {
      if (idx % 2 === 1) {
        const pre = document.createElement("pre");
        pre.style.cssText = "margin:0 0 8px;padding:8px;background:var(--bg);border-radius:3px;overflow-x:auto;font-size:12px";
        pre.textContent = part.replace(/\n$/, "");
        el.appendChild(pre);
        return;
      }
      for (const line of part.split(/\n{2,}|\n/).filter((l) => l.trim() !== "")) {
        const m = line.match(/^(#{1,6}) (.*)/);
        if (m) {
          const h = document.createElement(`h${m[1].length}`);
          h.style.cssText = "margin:0 0 6px;font-size:13px";
          h.textContent = m[2];
          el.appendChild(h);
        } else {
          const p = document.createElement("p");
          p.style.cssText = "margin:0 0 6px;line-height:1.6";
          for (const bit of line.split(/(`[^`]*`|\*\*[^*]*\*\*)/)) {
            if (bit.startsWith("`") && bit.endsWith("`") && bit.length > 1) {
              const c = document.createElement("code");
              c.style.cssText = "background:var(--bg);padding:1px 4px;border-radius:2px;font-size:11px";
              c.textContent = bit.slice(1, -1);
              p.appendChild(c);
            } else if (bit.startsWith("**") && bit.endsWith("**") && bit.length > 3) {
              const b = document.createElement("strong");
              b.textContent = bit.slice(2, -2);
              p.appendChild(b);
            } else if (bit) p.appendChild(document.createTextNode(bit));
          }
          el.appendChild(p);
        }
      }
    });
  }, [text]);
  return <div ref={ref} style={{ color: ink, fontSize: 13 }} />;
}

export function renderValueContent(v: WValue, renderer: RendererKind, portName: string, onDrillIn?: (v: WValue, name: string) => void): ReactNode {
  const pre = (s: string) => (
    <pre style={{ color: "var(--body)", whiteSpace: "pre-wrap", wordBreak: "break-word", margin: 0, fontSize: 12, fontFamily: "var(--mono)", lineHeight: 1.5 }}>{s}</pre>
  );
  if (v.type === "Text") {
    const fm = /^‹file:([^,›]+),\s*([^›,]+),\s*([^›]*)›$/.exec(v.value);
    if (fm) {
      const path = fm[1].trim();
      const sizeStr = fm[2].trim();
      const kept = fm[3].trim();
      const name = path.split("/").pop() ?? path;
      const folder = path.includes("/") ? path.slice(0, path.lastIndexOf("/")) : null;
      const ext = (name.split(".").pop() ?? "").toLowerCase();
      const extKind: Record<string, string> = {
        html: "HTML", htm: "HTML", css: "CSS", js: "JavaScript", ts: "TypeScript",
        json: "JSON", csv: "CSV", txt: "Text", md: "Markdown",
        png: "Image", jpg: "Image", jpeg: "Image", gif: "Image", svg: "Image", webp: "Image",
        mp3: "Audio", wav: "Audio", ogg: "Audio",
        pdf: "PDF",
      };
      const kind = extKind[ext] ?? "File";
      const noteText = kept === "kept by hash"
        ? `Content not stored in the run log — this folder keeps a hash only. To view contents here, set the folder’s keep to “bytes”.`
        : kept;
      return (
        <div style={{ padding: "24px 16px", textAlign: "center" }}>
          <div style={{ fontSize: 11, letterSpacing: "0.08em", textTransform: "uppercase", color: dim, marginBottom: 8 }}>{kind} file</div>
          <div style={{ color: ink, fontWeight: 600, fontSize: 15, marginBottom: 6, wordBreak: "break-all" }}>{name}</div>
          {folder && (
            <div style={{ fontSize: 11, color: dim, marginBottom: 4 }}>
              folder: <span style={{ color: "var(--accent)" }}>{folder}</span>
            </div>
          )}
          <div style={{ fontSize: 11, color: dim, marginBottom: 16 }}>{sizeStr}</div>
          <div style={{ fontSize: 11, color: dim, background: "var(--surface-2)", border: "1px solid var(--border)", borderRadius: 4, padding: "8px 12px", display: "inline-block", maxWidth: 340, lineHeight: 1.6 }}>
            {noteText}
          </div>
        </div>
      );
    }
  }
  // A value's own image or sound only: a URL would load from wherever it names, whatever renderer
  // was picked for the value before it.
  if (renderer === "image" && v.type === "Text" && v.value.startsWith("data:image/"))
    return <img src={v.value} alt={portName} style={{ maxWidth: "100%", maxHeight: 400, objectFit: "contain", display: "block", margin: "0 auto" }} />;
  if (renderer === "audio" && v.type === "Text" && v.value.startsWith("data:audio/"))
    return <audio controls src={v.value} style={{ width: "100%" }} />;
  if (renderer === "html" && v.type === "Text")
    return <iframe srcDoc={inertHtml(v.value)} sandbox="" title="html preview" style={{ width: "100%", height: 420, border: "1px solid var(--border)", borderRadius: 3 }} />;
  if (renderer === "json" && v.type === "Text") {
    try { return pre(JSON.stringify(JSON.parse(v.value), null, 2)); } catch {}
  }
  if (renderer === "markdown" && v.type === "Text") return <MarkdownView text={v.value} />;
  if (renderer === "text" && v.type === "Text") return pre(v.value);
  if (renderer === "table" && v.type === "List") {
    const rows = v.value.filter((r) => r.type === "Record");
    if (rows.length > 0) {
      const keys: string[] = [];
      const seen = new Set<string>();
      for (const r of rows) {
        if (r.type !== "Record") continue;
        for (const [k] of r.value) if (!seen.has(k)) { seen.add(k); keys.push(k); }
      }
      return (
        <div style={{ overflowX: "auto" }}>
          <table style={{ borderCollapse: "collapse", fontSize: 12, color: ink, width: "100%" }}>
            <thead>
              <tr>{keys.map((k) => <th key={k} style={{ padding: "4px 8px", textAlign: "left", borderBottom: "1px solid var(--border)", color: dim, fontWeight: 500 }}>{k}</th>)}</tr>
            </thead>
            <tbody>
              {rows.map((r, i) => {
                if (r.type !== "Record") return null;
                const map = new Map(r.value);
                return (
                  <tr key={i}>
                    {keys.map((k) => {
                      const cell = map.get(k);
                      return <td key={k} style={{ padding: "3px 8px", verticalAlign: "top", borderBottom: "1px solid color-mix(in srgb, var(--border) 20%, transparent)" }}>{cell ? formatValue(cell) : "—"}</td>;
                    })}
                  </tr>
                );
              })}
            </tbody>
          </table>
        </div>
      );
    }
  }
  if (renderer === "record" && v.type === "Record") {
    return (
      <table style={{ borderCollapse: "collapse", fontSize: 12, color: ink, width: "100%" }}>
        <tbody>
          {v.value.map(([k, val]) => (
            <tr key={k}>
              <td style={{ padding: "3px 8px", color: dim, whiteSpace: "nowrap", verticalAlign: "top", borderBottom: "1px solid color-mix(in srgb, var(--border) 20%, transparent)" }}>{k}</td>
              <td style={{ padding: "3px 8px", wordBreak: "break-word", whiteSpace: "pre-wrap", borderBottom: "1px solid color-mix(in srgb, var(--border) 20%, transparent)" }}>
                <span style={{ display: "flex", alignItems: "flex-start", gap: 6 }}>
                  <span style={{ flex: 1 }}>{formatValue(val)}</span>
                  {onDrillIn && (
                    <button onClick={() => onDrillIn(val, k)} style={{ ...small, padding: "0px 4px", fontSize: 9, flexShrink: 0 }} title="view value">⤢</button>
                  )}
                </span>
              </td>
            </tr>
          ))}
        </tbody>
      </table>
    );
  }
  return pre(formatValue(v));
}

export function ValueModal({ value, portName, onClose }: { value: WValue; portName: string; onClose: () => void }) {
  const box = useRef<HTMLDivElement>(null);
  useFocusTrap(box);
  const [stack, setStack] = useState<Array<{ value: WValue; name: string }>>([]);
  const current = stack.length > 0 ? stack[stack.length - 1] : { value, name: portName };
  const [renderer, setRenderer] = useState<RendererKind>(() => detectRenderer(value));
  const available = useMemo(() => availableRenderers(current.value), [current.value]);

  useEffect(() => {
    const fn = (e: KeyboardEvent) => { if (e.key === "Escape") onClose(); };
    window.addEventListener("keydown", fn);
    return () => window.removeEventListener("keydown", fn);
  }, [onClose]);

  const push = useCallback((v: WValue, name: string) => {
    setStack((s) => [...s, { value: v, name }]);
    setRenderer(detectRenderer(v));
  }, []);

  const pop = () => {
    const next = stack.slice(0, -1);
    setStack(next);
    const prev = next.length > 0 ? next[next.length - 1] : { value, name: portName };
    setRenderer(detectRenderer(prev.value));
  };

  return (
    <div
      ref={box}
      role="dialog"
      aria-modal="true"
      aria-label={`value of ${current.name}`}
      onMouseDown={(e) => e.target === e.currentTarget && onClose()}
      style={{ position: "fixed", inset: 0, background: "var(--overlay)", display: "flex", alignItems: "center", justifyContent: "center", zIndex: 1000 }}
    >
      <div style={{ background: "var(--surface-2)", border: "1px solid var(--border)", borderRadius: 6, maxWidth: 820, width: "calc(100vw - 32px)", maxHeight: "calc(100vh - 64px)", display: "flex", flexDirection: "column", color: ink, fontSize: 13 }}>
        <div style={{ display: "flex", alignItems: "center", gap: 8, padding: "8px 12px", borderBottom: "1px solid var(--border)", flexShrink: 0 }}>
          {stack.length > 0 && (
            <button onClick={pop} style={{ background: "transparent", border: "none", color: dim, cursor: "pointer", fontSize: 14, padding: "0 2px", lineHeight: 1 }} title="back">←</button>
          )}
          <span style={{ color: dim, fontSize: 11 }}>{current.name}</span>
          <span style={{ flex: 1 }} />
          <select
            value={renderer}
            onChange={(e) => setRenderer(e.target.value as RendererKind)}
            style={{ font: "inherit", fontSize: 11, color: dim, background: "var(--bg)", border: "1px solid var(--border)", borderRadius: 3, padding: "2px 6px" }}
          >
            {available.map((r) => <option key={r} value={r}>{RENDERER_LABELS[r]}</option>)}
          </select>
          <button onClick={onClose} style={{ background: "transparent", border: "none", color: dim, cursor: "pointer", fontSize: 16, padding: "0 4px", lineHeight: 1 }} title="close">×</button>
        </div>
        <div style={{ overflow: "auto", padding: 12, flex: 1, minHeight: 0 }}>
          {renderValueContent(current.value, renderer, current.name, push)}
        </div>
      </div>
    </div>
  );
}

function Port({ port, value, ran }: { port: WPort; value: WValue | null | undefined; ran: boolean }) {
  const [modalOpen, setModalOpen] = useState(false);
  const canExpand = ran && value != null;
  return (
    <div style={{ display: "flex", flexDirection: "column", border: "1px solid var(--border)", borderRadius: 3, padding: "3px 6px" }}>
      <div style={{ display: "flex", alignItems: "center", gap: 4 }}>
        <span style={{ color: ink }}>{port.name}</span>
        <span style={{ color: dim }}>{typeLabel(port.ty)}</span>
        <span style={{ flex: 1 }} />
        {canExpand && (
          <button onClick={() => setModalOpen(true)} style={{ ...small, padding: "0px 4px", fontSize: 10, lineHeight: 1.4 }} title="view value">⤢</button>
        )}
      </div>
      {ran && (
        <div style={{ color: value === null || value === undefined ? dim : "var(--body)", wordBreak: "break-word", whiteSpace: "pre-wrap" }}>
          <Shown text={show(value)} />
        </div>
      )}
      {modalOpen && value != null && <ValueModal value={value} portName={port.name} onClose={() => setModalOpen(false)} />}
    </div>
  );
}
