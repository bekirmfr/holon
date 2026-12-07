// The canvas's level for the tab shown (canvasLevel.ts; web-console-L4.md §5.2), and the
// Statements level's wiring: the statement graph of the text as typed (drawn again after a pause in
// the typing; a text that doesn't parse keeps the last graph that did, and says so), the cursor's
// line selecting its row, a row picked putting the cursor on its mark, and a row opened showing its
// nodes on the Nodes level, framed. `l` switches. In View runs the graph is the text of the version
// the run ran on (printed from its canvas, as the text pane shows it), with the run drawn on it
// (runRows.ts); its Nodes level is the node canvas with values. In Edit, a flow that is deployed
// has its rows new against the version deployed marked (StatementGraph's `against`): that
// version's text, as its document says it (holonText.ts documentText, as the Review reads it).

import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { Edge } from "@xyflow/react";
import type { Evaluator } from "./holon";
import { documentText, printLater, type FlowGraph, type GraphRow } from "./holonText";
import { checkedNow, compiledNow, requestChecked, requestCompiled, requestGraph, when, type Handle } from "./compiler";
import { getDeployedDocument } from "./server";
import { rowsFromCompiled, keepLevel, LEVELS, lineAt, rowOnCanvas, rowsMay, type CanvasLevel, type RowMay } from "./canvasLevel";
import { groupByStatements, type Grouped } from "./statementGroups";
import { graphRun, rowsOnCanvas, type RunOnCanvas } from "./runRows";
import type { GraphRun } from "./StatementGraph";
import type { PrimitiveNodeType } from "./PrimitiveNode";
import type { TextAsk } from "./TextPane";
import type { PickedRow } from "./inspectText";
import { syncKeyOf, type FlowMeta } from "./tabs";
import { useKeys } from "./ui/Keys";

/** How long typing pauses before the graph is drawn again, as the text pane compiles. */
const PAUSE_MS = 300;

const message = (e: unknown) => (e instanceof Error ? e.message : String(e));

type Drawn = { tab: number; text: string; graph: FlowGraph | null; error: string | null };

export function useCanvasLevel({
  flow,
  setFlow,
  nodes,
  edges,
  canvasKey,
  ev,
  tab,
  enabled,
  inspecting,
  showText,
  onOpened,
  onPicked,
  run = null,
  deployed = null,
  viewSource = null,
}: {
  flow: FlowMeta;
  setFlow: (update: (m: FlowMeta) => FlowMeta) => void;
  nodes: PrimitiveNodeType[];
  edges: Edge[];
  /** The canvas's structure (flowDoc.ts's structuralKey): it changes when the structure does. */
  canvasKey: string;
  ev: Evaluator;
  /** The tab shown: a tab shown anew is drawn at once, not after a pause. */
  tab: number;
  /** Whether the editor is shown (its keys are on). */
  enabled: boolean;
  /** Whether the Inspector is open: what each row may do is worked out only for it. */
  inspecting: boolean;
  /** Ask the text pane, opening it first when it is shut. */
  showText: (ask: TextAsk) => void;
  /** A row opened: the canvas's nodes it stands for (none matched: the whole flow), to select
   *  and frame once the Nodes level shows. */
  onOpened: (ids: string[]) => void;
  /** In View runs, a row picked: the canvas's nodes it stands for, for the Inspector. */
  onPicked?: (ids: string[]) => void;
  /** In View runs, the run shown, as replayed on the canvas: drawn on the rows. */
  run?: RunOnCanvas | null;
  /** In Edit, the flow's deployment and the version it runs: the rows new against it are marked. */
  deployed?: { slug: string; unit: string } | null;
  /** In View runs, the text the version shown was kept as (useTextPane.ts's): drawn as it is,
   *  the canvas not printed for it. */
  viewSource?: string | null;
}) {
  const viewing = flow.viewing !== null;
  const level: CanvasLevel = flow.level;
  // The graph is drawn for the Statements level, and for the Grouped one, which lays the nodes out
  // by its rows.
  const statements = level !== "nodes";
  const grouping = level === "grouped";
  const name = useRef(flow.name);
  name.current = flow.name;
  const setLevel = useCallback(
    (l: CanvasLevel) => {
      setFlow((m) => (m.level === l ? m : { ...m, level: l }));
      keepLevel(name.current, l);
    },
    [setFlow],
  );
  useKeys("editor", { l: () => setLevel(LEVELS[(LEVELS.indexOf(level) + 1) % LEVELS.length]) }, { enabled });

  // The text drawn: as typed while it stands for the canvas (a mistake in it too: the graph then
  // keeps its last), else the canvas printed. In View runs, always the canvas printed: the version
  // shown, as the text pane prints it.
  const key = useMemo(
    () => syncKeyOf(nodes, edges, flow.settings, flow.name),
    // canvasKey changes exactly when the structure does.
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [canvasKey, flow.settings, flow.name],
  );
  const typed = !viewing && flow.text.value !== null && flow.text.key === key ? flow.text.value : viewing ? viewSource : null;
  // The canvas printed, off the page's thread (compiler.ts): until it is, the last graph stays.
  const printing = statements && typed === null;
  const [printedFor, setPrintedFor] = useState<{ key: string; text: string | null } | null>(null);
  useEffect(() => {
    if (!printing) return;
    const h = printLater(flow.name, { nodes: nodes as unknown[], edges: edges as unknown[], server: flow.settings }, ev, undefined, { flow: flow.name, by: "statements view" });
    let on = true;
    when(
      h,
      (text) => on && setPrintedFor({ key, text }),
      () => on && setPrintedFor({ key, text: null }),
    );
    return () => {
      on = false;
      h.release();
    };
    // Printed again when the canvas's structure changes, as the text pane prints it.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [printing, key, ev]);
  const printed = printing && printedFor?.key === key ? printedFor.text : null;
  /** The canvas is being printed: nothing new to draw yet. */
  const waiting = printing && printedFor?.key !== key;
  const source = typed ?? printed;

  const [drawn, setDrawn] = useState<Drawn | null>(null);
  const drawnNow = useRef(drawn);
  drawnNow.current = drawn;
  // Shown again (another tab, or this one's statements after its nodes), it is drawn at once.
  const fresh = useRef(true);
  useEffect(() => {
    if (!statements) {
      fresh.current = true;
      return;
    }
    const last = drawnNow.current?.tab === tab ? drawnNow.current : null;
    const was = fresh.current ? null : last;
    fresh.current = false;
    if (waiting) {
      fresh.current = was === null;
      return;
    }
    if (source === null) {
      setDrawn({ tab, text: last?.text ?? "", graph: last?.graph ?? null, error: "the canvas can't be written as text yet" });
      return;
    }
    if (was && was.text === source && was.error === null) return;
    // The graph is read off the page's thread; a text typed over lets its reading go.
    let h: Handle<FlowGraph> | null = null;
    const draw = () => {
      h = requestGraph<FlowGraph>(source, false, { flow: name.current });
      when(
        h,
        (graph) => setDrawn({ tab, text: source, graph, error: null }),
        (e) => setDrawn({ tab, text: last?.text ?? source, graph: last?.graph ?? null, error: message(e) }),
      );
    };
    if (!was) {
      draw();
      return () => h?.release();
    }
    const t = setTimeout(draw, PAUSE_MS);
    return () => {
      clearTimeout(t);
      h?.release();
    };
  }, [statements, source, tab, waiting]);
  const shown = drawn?.tab === tab ? drawn : null;
  const graph = shown?.graph ?? null;

  // Where the text's cursor is, and the line it is on: its row is selected.
  const [caret, setCaret] = useState<number | null>(null);
  const paneText = !flow.text.open ? null : viewing ? source : flow.text.value;
  const cursorLine = caret !== null && paneText !== null ? lineAt(paneText, caret) : null;

  // The graph's text compiled: which nodes each row stands for, and what each may do.
  // From the text's one compile (compiler.ts): had already where the text pane or the canvas
  // asked for it, else awaited off the page's thread.
  const rowsText = statements && shown?.graph ? shown.text : null;
  const [rowsTick, setRowsTick] = useState(0);
  useEffect(() => {
    // In view (read only) from the text's steps; while editing, once the text is taken.
    if (rowsText === null || (viewing ? compiledNow(rowsText) : checkedNow(rowsText))) return;
    const h = (viewing ? requestCompiled : requestChecked)(rowsText, undefined, { flow: name.current });
    let on = true;
    when(h, () => on && setRowsTick((n) => n + 1));
    return () => {
      on = false;
      h.release();
    };
  }, [rowsText, viewing]);
  const compiled = useMemo(() => {
    const c = rowsText === null ? undefined : viewing ? compiledNow(rowsText) : checkedNow(rowsText);
    return c ? rowsFromCompiled(rowsText!, c, ev) : null;
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [rowsText, ev, rowsTick, viewing]);
  const may = useMemo((): Map<string, RowMay[]> | null => (inspecting && graph && compiled ? rowsMay(graph, compiled, ev) : null), [inspecting, graph, compiled, ev]);

  const canvas = useRef({ nodes, edges });
  canvas.current = { nodes, edges };
  // The run on the rows: each row's nodes on the canvas the run was replayed on.
  const rows = useMemo(
    () => (viewing && graph && compiled ? rowsOnCanvas(graph, compiled, canvas.current) : null),
    // canvasKey changes exactly when the canvas's structure does.
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [viewing, graph, compiled, canvasKey],
  );
  const drawnRun = useMemo((): GraphRun | null => (rows && run ? graphRun(rows, run) : null), [rows, run]);

  // The Grouped level's layout: the canvas's nodes in their statements' frames. Laid out again
  // when the graph or the canvas's structure changes, or its nodes are first measured.
  const measured = nodes.every((n) => n.measured?.width !== undefined);
  const grouped = useMemo(
    (): Grouped | null =>
      grouping && graph && compiled ? groupByStatements(graph, rows ?? rowsOnCanvas(graph, compiled, canvas.current), canvas.current.nodes, canvas.current.edges) : null,
    // canvasKey changes exactly when the canvas's structure does.
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [grouping, graph, compiled, rows, canvasKey, measured],
  );

  // The version deployed, as text, read once per version while its statements are shown in Edit.
  const against = statements && !viewing ? deployed : null;
  const againstKey = against ? `${against.slug} ${against.unit}` : null;
  const [deployedText, setDeployedText] = useState<{ key: string; text: string | null } | null>(null);
  const deployedNow = useRef(deployedText);
  deployedNow.current = deployedText;
  useEffect(() => {
    if (!against || deployedNow.current?.key === againstKey) return;
    let live = true;
    const said = (text: string | null) => live && setDeployedText({ key: againstKey!, text });
    getDeployedDocument(against.slug, against.unit, {}, "steps").then(
      (doc) => {
        try {
          said(documentText(against.slug, doc));
        } catch {
          said(null);
        }
      },
      // Not read (gone, or not this caller's to read): nothing is marked new.
      () => said(null),
    );
    return () => {
      live = false;
    };
    // The key says the deployment and its version.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [againstKey]);
  const againstText = againstKey !== null && deployedText?.key === againstKey ? deployedText.text : null;
  const [againstDrawn, setAgainstDrawn] = useState<{ text: string; graph: FlowGraph | null } | null>(null);
  useEffect(() => {
    if (againstText === null) return;
    const h = requestGraph<FlowGraph>(againstText, false, { flow: name.current, priority: 1 });
    let on = true;
    when(
      h,
      (graph) => on && setAgainstDrawn({ text: againstText, graph }),
      // The version deployed has no graph: nothing is marked new.
      () => on && setAgainstDrawn({ text: againstText, graph: null }),
    );
    return () => {
      on = false;
      h.release();
    };
  }, [againstText]);
  const againstGraph = againstText !== null && againstDrawn?.text === againstText ? againstDrawn.graph : null;
  // The row picked last: the Inspector shows it while the cursor is where picking it put it.
  const [picked, setPicked] = useState<PickedRow | null>(null);
  const onPick = useCallback(
    (row: GraphRow, band: number, index: number) => {
      setPicked({ band, index, to: row.at.to });
      showText({ do: "select", from: row.at.from, to: row.at.to });
      if (viewing && compiled) onPicked?.(rowOnCanvas(row, compiled, canvas.current));
    },
    [showText, viewing, compiled, onPicked],
  );
  const onOpen = useCallback(
    (row: GraphRow) => {
      const ids = compiled ? rowOnCanvas(row, compiled, canvas.current) : [];
      setLevel("nodes");
      onOpened(ids);
    },
    [compiled, setLevel, onOpened],
  );

  return {
    level,
    setLevel,
    graph,
    /** In Edit, the version deployed's graph: the rows new against it are marked. */
    against: againstGraph,
    /** In View runs, the run as the rows show it. */
    run: drawnRun,
    /** At the Grouped level, where each node is drawn and the frames round them. */
    grouped,
    /** Why the text drawn has no graph now (it doesn't parse): the last one stays. */
    error: shown?.error ?? null,
    caret,
    setCaret,
    cursorLine,
    paneText,
    picked,
    may,
    onPick,
    onOpen,
  };
}
