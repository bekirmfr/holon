// The authoring canvas: a palette (derived from core's catalog) on the left, a blueprint canvas on
// the right. Drag a primitive across to place a typed node. Nothing here re-asserts a primitive's
// shape; every placed node reads its ports from the catalog interface (I1). The canvas's own
// operations live in canvasOps.ts, its panels in CanvasPanels.tsx, the pages over it in Pages.tsx,
// and its undo history and deployment table in their hooks.

import { lazy, Suspense, useCallback, useEffect, useMemo, useRef, useState, type CSSProperties, type DragEvent, type MouseEvent as ReactMouseEvent } from "react";
import {
  ReactFlow,
  ReactFlowProvider,
  Background,
  BackgroundVariant,
  Controls,
  Panel,
  useNodesState,
  useEdgesState,
  useReactFlow,
  useStoreApi,
  addEdge,
  type NodeTypes,
  type Connection,
  type Edge,
  type EdgeChange,
  type NodeChange,
} from "@xyflow/react";
import { holdOff, lookingOnly, whenFree } from "./lockedGraph";
import "@xyflow/react/dist/style.css";

import {
  ensureReady,
  primitiveCatalog,
  primitiveDocs,
  variadicPrimitives,
  compatible,
  Evaluator,
  type WUnit,
  type WValue,
  manifestItems,
  manifestTrigger,
  describeItem,
} from "./holon";
import { changesToDecide } from "./access";
import { toDecide, yourSteps } from "./decisions";
import { changeDeployment, deleteDeployment, forgetKeys, type Forgotten, getDeployedText, getFlow, getManifest, getPrefs, replayVersion, setPrefs, type FlowDocument, type FlowRecord } from "./server";
import { mayDiff } from "./mayItems";
import type { MayHere } from "./mayHere";
import { MayStrip } from "./MayStrip";
import { RunStrip } from "./RunStrip";
import { rowShows } from "./runRows";
import { outputColor } from "./theme";
import { Palette, DND_MIME, FLOW_PREFIX, SAVED_NOT_PLACED } from "./Palette";
import { PrimitiveNode, type PrimitiveNodeType } from "./PrimitiveNode";
import { UnitTree } from "./UnitTree";
import { Inspector } from "./ViewPanes";
import { structuralKey } from "./flowDoc";
import { knownNames, rememberName, restoreDocument } from "./docUnits";
import { DialogProvider, useDialog } from "./Dialog";
import { ToastProvider, useToast } from "./ui/Toast";
import { TryRequest } from "./TryRequest";
import { DeploySettings, DEFAULT_SETTINGS, NO_NEEDS, type CodeNeeds } from "./DeploySettings";
import { deploymentSettings, textSettings } from "./deploymentSettings";
import { EditBottomPane, ProblemsTab, ReplayDraft, type Problem } from "./BottomPane";
import { useBottomPane } from "./useBottomPane";
import { templateNames } from "./templates";
import { primitiveName, stageClosure, stageHeld, unitFor, unitsCarried } from "./canvasUnits";
import type { CarriedUnits } from "./carriedUnits";
import {
  deriveServer,
  type DerivedServer,
  excludeProjectedOutput,
  nodeFromPalette,
  flowUnitHash,
  groupSelection,
  lighterTriggers,
  projectCanvas,
  takesTrigger,
  tieEdge,
  triggersOf,
  untiedSinks,
  unitArgs,
  type Projection,
} from "./canvasOps";
import { expandComposite } from "./composites";
import { CanvasHead, FlowTabs, FlowToolbar, ProjectionPanel } from "./CanvasPanels";
import { StatementFrames } from "./StatementFrames";
import { GESTURES } from "./canvasGestures";
import { StatementGraph } from "./StatementGraph";
import { InspectorText } from "./InspectorText";
import { useCanvasLevel } from "./useCanvasLevel";
import { compilerLaid, tidyPositions } from "./canvasTidy";
import { FlowPage } from "./FlowPage";
import { pageOf, routeOfPage, shownAt, type AppPage } from "./Pages";
import { EditorHome } from "./EditorHome";
import { FlowsPage } from "./FlowsPage";
import { ApprovalsPage, WAITING_LIST, waitingKey } from "./ApprovalsPage";
import { ReviewPage } from "./ReviewPage";
import { useApprovals } from "./useApprovals";
import { useCan, useHostPages, type Answer } from "./can";
import { LibraryPage } from "./LibraryPage";
import { format, nothingAt, nothingToReopen, parentOf, same, type Route } from "./routes";
import { PageBoundary } from "./ui/Boundary";
import { reopening } from "./reopen";
import { KeysDialog, pick, useKeys } from "./ui/Keys";
import { usePaletteRuns } from "./usePaletteRuns";
import { CommandPalette } from "./ui/CommandPalette";
import type { ColonCommand, Command } from "./commands";
import { useHashRoute, type Navigate } from "./useHashRoute";
import { applyTheme, applyUi, storedTheme, storedUi, useDark, type Ui } from "./look";
import { useCanvasHistory } from "./useCanvasHistory";
import { useDeployments } from "./useDeployments";
import { buildSample, samples, type Sample } from "./samples";
import { blankTab, freshTab, metaSetter, savedKeyOf, settingsOf, sourceToSave, syncKeyOf, tabFromDocument as tabFromDoc, tabKind, type FlowMeta, type Mode, type TabState } from "./tabs";
import { NodeActions, NodeDocs, nodeDescriber } from "./NodeDocs";
import { AuthGate, useSignOut, type Me } from "./AuthGate";
import { Shell, type Waiting } from "./ui/Shell";
import { PolicyPage, ResourcesPage } from "./HostPages";
import { OwnedPage, PeoplePage } from "./PeoplePages";
import { checkRunLog, OverviewPage } from "./OverviewPage";
import { compileHolon, documentText, printHolon, printLinesLater, sourceOf, withUnits } from "./holonText";
import { fitOf, sized, type FitOptions } from "./canvasSizes";
import { BACKGROUND, requestFacts, requestTidied, stoppedSaid, when } from "./compiler";
import { useCanvasFacts } from "./canvasFacts";
import { Compiling } from "./Compiling";
import { WORDS } from "./compilingWords";
import { askText, TextPane, type TextAsk } from "./TextPane";
import type { Inspected } from "./holonText";
import { useTextPane } from "./useTextPane";
import { WelcomePage } from "./WelcomePage";
import type { ManualAt } from "./ManualPage";
import { readPrefs, withPane, type EditorPane, type Prefs } from "./home";
import { Coverable } from "./covered";
import { inspectorRun, useViewMode, ViewModePanes } from "./useViewMode";
import { useCompositeOverlay } from "./useCompositeOverlay";
import { useSavedFlows } from "./useSavedFlows";
import { useDeployFlow } from "./useDeployFlow";
import { useTabs } from "./useTabs";
import { useModeSwitch } from "./useModeSwitch";
import { useMarketplace } from "./useMarketplace";
import { MARKET_PREFIX } from "./marketplace";

// The docs tab, with the manual in it: loaded when first opened, not with the editor.
const ManualPage = lazy(() => import("./ManualPage").then((m) => ({ default: m.ManualPage })));

const nodeTypes = { primitive: PrimitiveNode } as unknown as NodeTypes;

/** Why one of the host's pages isn't shown: the server's refusal of what viewing it needs. */
const notShown = (answer: Answer) => (answer === true ? "" : `This page isn't shown to you: ${answer}.`);

function Canvas({
  catalog,
  variadic,
  page,
  setPage,
  route,
  routeFromReplace,
  navigate,
  pendingNew,
  docs,
  me,
  pages,
  start,
}: {
  catalog: WUnit[];
  variadic: Set<string>;
  /** Who is signed in (AuthGate.tsx). */
  me: Me;
  /** The host's pages they are shown, and the answers they follow (useCan.tsx). */
  pages: ReturnType<typeof useHostPages>;
  /** What the editor keeps with the account (home.ts): home's panes, the welcome, the look,
   *  which of the editor's panes are hidden. */
  start: {
    prefs: Prefs;
    onPrefs: (p: Prefs) => void;
    onNew: () => void;
    /** Show every key (the ? dialog). */
    showKeys: () => void;
    /** Whether the command palette is open (the top bar opens it too), and opening or closing it. */
    finding: boolean;
    onFinding: (open: boolean) => void;
    /** How many things wait for a person, told when it changes (the nav's count). */
    onWaiting: (w: Waiting) => void;
  };
  page: AppPage;
  setPage: (p: AppPage) => void;
  /** Where the address says the editor is (routes.ts), and going somewhere. */
  route: Route;
  /** Whether a replace wrote `route` (useHashRoute.ts): the editor saying where it was, not a
   *  place asked for. */
  routeFromReplace: boolean;
  navigate: Navigate;
  pendingNew: { nonce: number } | null;
  docs: Map<string, string>;
}) {
  const dialog = useDialog();
  const leave = useSignOut();
  const toast = useToast();
  const dark = useDark();
  const [nodes, setNodes, onNodesChange] = useNodesState<PrimitiveNodeType>([]);
  const [edges, setEdges, onEdgesChange] = useEdgesState<Edge>([]);
  const { screenToFlowPosition, getNode, getNodes, getEdges, getViewport, setViewport, getInternalNode } =
    useReactFlow<PrimitiveNodeType>();
  // Fitting the view: the canvas library fits only nodes it has drawn, and only those
  // in view are drawn, so the fit is worked out here from each node's size, measured or told
  // (canvasSizes.ts). A flow too large to fit at the smallest zoom is shown from its start.
  const fitStore = useStoreApi<PrimitiveNodeType>();
  const fitWaiting = useRef<FitOptions | null>(null);
  const fitView = useCallback(
    (options: FitOptions = {}): Promise<boolean> => {
      const { width, height, minZoom, maxZoom } = fitStore.getState();
      const want = options.nodes ? new Set(options.nodes.map((n) => n.id)) : null;
      // Asked before the flow's nodes are on the canvas (a flow opening): fitted when they are, as
      // the canvas library's own fit waits for them. Else a flow kept with its layout, which
      // nothing lays out again, stayed at the view its document says (zoom 0: nothing in sight).
      if (want === null && getNodes().length === 0) {
        fitWaiting.current = options;
        return Promise.resolve(true);
      }
      fitWaiting.current = null;
      const view = fitOf(want ? getNodes().filter((n) => want.has(n.id)) : getNodes(), width, height, options.minZoom ?? minZoom, options.maxZoom ?? maxZoom, options.padding ?? 0.1, want === null);
      return view ? setViewport(view, { duration: options.duration }) : Promise.resolve(true);
    },
    [fitStore, getNodes, setViewport],
  );
  const hasNodes = nodes.length > 0;
  useEffect(() => {
    if (!hasNodes || !fitWaiting.current) return;
    const r = requestAnimationFrame(() => fitWaiting.current && void fitView(fitWaiting.current));
    return () => cancelAnimationFrame(r);
  }, [hasNodes, fitView]);
  // A canvas put in place whole with nodes already there (View to Edit and back, of a flow kept
  // with its layout): nothing lays it out, so nothing fitted it, and it stayed at the view its
  // document says (zoom 0: nothing in sight). Fitted whenever nodes are shown at no zoom at all.
  useEffect(() => {
    if (nodes.length === 0) return;
    const r = requestAnimationFrame(() => getViewport().zoom === 0 && void fitView({ padding: 0.1 }));
    return () => cancelAnimationFrame(r);
  }, [nodes, getViewport, fitView]);
  const idRef = useRef(0);
  // The one in-browser workspace every placed composite lives in (see Projection below).
  // Declared first because saving and opening a flow read and fill it too.
  const ev = useMemo(() => new Evaluator(), []);
  // Projection state, declared here (not with the Projection section below) because New and
  // Open reset it. See that section for what each field means.
  // Projection state, declared here because New and Open reset it (see canvasOps.ts).
  const [projection, setProjection] = useState<Projection | null>(null);
  const [projError, setProjError] = useState<string>("");
  // Which placed nodes a projection error implicates — derived from the structured error's own
  // indices (see encapErrorNodeIndices), not guessed. Purely presentational: never read by
  // onProject/onDrop, never affects hashing — a node's identity doesn't know it's "wrong."
  const [errorNodeIds, setErrorNodeIds] = useState<Set<string>>(new Set());
  // Which of the editor's panes show (`c i v b`; the text is each tab's own), kept with the
  // account (home.ts).
  const { prefs, onPrefs } = start;
  const paneShown = (p: EditorPane) => !(prefs.hidden ?? []).includes(p);
  const showPane = useCallback((p: EditorPane, shown: boolean) => onPrefs({ ...prefs, hidden: withPane(prefs.hidden, p, shown) }), [prefs, onPrefs]);
  const inspectorOpen = paneShown("inspector");
  const onInspectorOpen = useCallback((open: boolean) => showPane("inspector", open), [showPane]);
  // On a phone the side panels lie over the canvas (styles.css), so they start folded there.
  const [paletteOpen, setPaletteOpen] = useState(() => {
    if (phone()) return false;
    try { return localStorage.getItem("holon.palette") !== "closed"; } catch { return true; }
  });
  const onPaletteOpen = useCallback((open: boolean) => {
    setPaletteOpen(open);
    try { localStorage.setItem("holon.palette", open ? "open" : "closed"); } catch { /* ignore */ }
  }, []);
  // The bottom pane (`b`): in Edit its tabs (useBottomPane.ts), in View runs Runs and Run (ViewPanes.tsx).
  const bottomShown = paneShown("bottom");
  const onBottomShown = useCallback((shown: boolean) => showPane("bottom", shown), [showPane]);

  const canvasKey = useMemo(() => structuralKey(nodes, edges), [nodes, edges]);
  useEffect(() => {
    setProjection((p) => (p && p.basis !== canvasKey ? null : p));
  }, [canvasKey]);

  // The last deploy or deployment error, shown in the toolbar and on the flows page.
  const [deployError, setDeployError] = useState("");
  // The deployment card asked for from the admin page's permissions, at its `n`th asking.
  const [focus, setFocus] = useState<{ slug: string; n: number } | null>(null);
  const focusSlug = route.kind === "flow" ? route.slug : null;
  useEffect(() => {
    if (focusSlug !== null) setFocus((f) => ({ slug: focusSlug, n: (f?.n ?? 0) + 1 }));
  }, [focusSlug]);
  // Where the docs tab is in the manual (null: its index): kept here, so it is where it was when
  // the tab shows again.
  // The manual's page is the address's (#docs.<page>@<heading>): a link in it is a navigation.
  const manualAt: ManualAt | null = route.kind === "docs" && route.page !== null ? { page: route.page, anchor: route.anchor } : null;
  const setManualAt = useCallback((at: ManualAt) => navigate({ kind: "docs", page: at.page, anchor: at.anchor }), [navigate]);

  // New and Open start from a clean slate: no projection, error highlight or inspect panel
  // carried over from the previous flow.
  const resetProjectionView = useCallback(() => {
    setProjection(null);
    setProjError("");
    setErrorNodeIds(new Set());
    setDeployError("");
  }, []);

  // ── the current flow (P4.8) ─────────────────────────────────────────────────────────────
  // Everything the active tab holds about its flow besides the canvas (tabs.ts's FlowMeta), as
  // one state: its name, whether it's saved, its deploy settings, what it was last saved as
  // (unsaved changes: the canvas differs from that), and view mode's deployment, version, run,
  // step and node. Switching tabs captures and restores it whole, so a field added to FlowMeta
  // needs nothing here. A saved flow is a named workspace document — nodes/edges/viewport
  // exactly as left, stored opaquely by the server (server.ts's FlowDocument), apart from the
  // content-addressed unit the same canvas projects to: presentation stays out of identity.
  const [flow, setFlow] = useState<FlowMeta>(() => freshTab(null).meta);
  const { name: flowName, settings, savedKey, notice, viewing } = flow;
  const setFlowName = useMemo(() => metaSetter(setFlow, "name"), []);
  const setSavedOnServer = useMemo(() => metaSetter(setFlow, "saved"), []);
  const setSavedAt = useMemo(() => metaSetter(setFlow, "savedAt"), []);
  const setSettings = useMemo(() => metaSetter(setFlow, "settings"), []);
  const setAsk = useMemo(() => metaSetter(setFlow, "ask"), []);
  const setSavedKey = useMemo(() => metaSetter(setFlow, "savedKey"), []);
  const setNotice = useMemo(() => metaSetter(setFlow, "notice"), []);
  const setViewing = useMemo(() => metaSetter(setFlow, "viewing"), []);
  const setViewUnit = useMemo(() => metaSetter(setFlow, "viewUnit"), []);
  const setViewTrace = useMemo(() => metaSetter(setFlow, "viewTrace"), []);
  const setSelectedRun = useMemo(() => metaSetter(setFlow, "selectedRun"), []);
  const setStep = useMemo(() => metaSetter(setFlow, "step"), []);
  const setInspectNode = useMemo(() => metaSetter(setFlow, "inspectNode"), []);
  // What opening a flow found wrong is said once, when its tab is shown, and then forgotten.
  useEffect(() => {
    if (!notice) return;
    toast(notice, "bad");
    setNotice("");
  }, [notice, toast, setNotice]);
  const bottom = useBottomPane({ text: flow.text.value, shown: bottomShown, onShown: onBottomShown });
  const beforeView = useRef<TabState["beforeView"]>(null);
  // The deployed document shown in view mode: what edit mode starts from when there is no saved
  // flow of that name.
  const viewDoc = useRef<FlowDocument | null>(null);
  // Whether a composite is open over the canvas (useCompositeOverlay, below): its undo, not the
  // flow's, then answers.
  const overlayOpen = useRef(false);
  // What is typed in the text is ahead of the canvas (useTextPane.ts's `locked`): until it is
  // taken or refused the canvas is looked at, not edited. `candidate`: that text's steps, drawn
  // meanwhile in place of the flow's nodes, which they become only when the text is taken.
  const textAhead = useRef(false);
  // A locked graph takes no edit by any route (lockedGraph.ts): the page's own writes to the
  // nodes and wires go through these, which refuse while it is locked. The plain setters are for
  // what is not an edit of a person's: the code taken, undo, a tab or a mode shown.
  // Why a write was refused, in the lock's own words (the ones shown on the canvas meanwhile).
  const lockSaid = useRef<string>(WORDS.locked);
  // An action the lock refuses says the lock's own line, in one place whatever was tried (a
  // drop, tidy, group, ungroup, a wire): where a person looks after acting, not in the deploy's
  // error box, and never nothing (review of 2026-12-07).
  const refusedByLock = useCallback(() => {
    if (!textAhead.current) return false;
    toast(lockSaid.current);
    return true;
  }, [toast]);
  const editNodes = useMemo(() => whenFree(() => textAhead.current, setNodes), [setNodes]);
  const editEdges = useMemo(() => whenFree(() => textAhead.current, setEdges), [setEdges]);
  const editSettings = useMemo(() => whenFree(() => textAhead.current, setSettings), [setSettings]);
  const onNodesLooked = useCallback((cs: NodeChange<PrimitiveNodeType>[]) => onNodesChange(textAhead.current ? lookingOnly(cs) : cs), [onNodesChange]);
  const onEdgesLooked = useCallback((cs: EdgeChange<Edge>[]) => onEdgesChange(textAhead.current ? lookingOnly(cs) : cs), [onEdgesChange]);
  const { history, restoring, histVersion, bump, undo, redo } = useCanvasHistory(
    nodes,
    edges,
    setNodes,
    setEdges,
    () => viewing !== null || overlayOpen.current || textAhead.current,
  );
  // The canvas as of this render, for callbacks that read it without depending on it.
  const live = useRef({ nodes, edges });
  live.current = { nodes, edges };
  // Tidy: the shared layout (graphLayout.ts) lays the nodes out, as the VS Code graph does. It moves the
  // nodes only, not the view; the move is one undoable step. Fit is its own button.
  const measuredNow = useCallback(() => {
    // The layout reads each node's drawn size: the page's own box for the node, which is what it occupies.
    // One pass over the nodes drawn (those in view), not a search of the page for each node.
    const drawnAt = new Map<string, HTMLElement>();
    for (const el of document.querySelectorAll<HTMLElement>(".react-flow__node[data-id]")) drawnAt.set(el.dataset.id!, el);
    return live.current.nodes.map((n) => {
      const el = drawnAt.get(n.id);
      const m = el ? { width: el.offsetWidth, height: el.offsetHeight } : (getInternalNode(n.id)?.measured ?? n.measured);
      const measured = m?.width !== undefined && m?.height !== undefined ? m : undefined;
      return measured ? { ...n, measured } : n;
    });
  }, [getInternalNode]);
  // A large canvas is laid out off the page's thread (compiler.ts), and shown once it is.
  const [laying, setLaying] = useState(false);
  const tidyCanvas = useCallback(() => {
    if (refusedByLock()) return;
    const ns = live.current.nodes;
    if (!(BACKGROUND && ns.length > BIG_CANVAS)) {
      const at = tidyPositions(measuredNow(), live.current.edges);
      editNodes(ns.map((n) => ({ ...n, position: at.get(n.id) ?? n.position })));
      return;
    }
    when(requestTidied(measuredNow(), live.current.edges), (at) => {
      // Laid out for the canvas as it was: one changed meanwhile keeps its places.
      // Locked since it was asked: not laid out, and said.
      if (live.current.nodes === ns && !editNodes(ns.map((n) => ({ ...n, position: at.get(n.id) ?? n.position })))) toast(lockSaid.current);
    });
  }, [setNodes, measuredNow]);
  // The text a save keeps with the flow (the pane's, as typed, while it stands for the canvas).
  const source = useMemo(() => sourceToSave(flow.text, syncKeyOf(nodes, edges, settings, flowName)), [flow.text, nodes, edges, settings, flowName]);
  const dirty = useMemo(
    // While viewing, what counts is whether the flow set aside had unsaved changes.
    () => (viewing ? (beforeView.current?.dirty ?? false) : savedKeyOf(nodes, edges, settings, source) !== savedKey),
    [nodes, edges, settings, source, savedKey, viewing],
  );
  // A canvas where the compiler laid it out (a sample, a text opened or deployed, the first text
  // typed into an empty one: canvasTidy.compilerLaid) opens tidied, once its nodes are drawn and
  // the tidy can read their sizes, and fitted. Not a step to undo, and not a change: a flow that
  // was saved stays so.
  // Only the nodes in view are drawn, so a canvas is ready to be laid out as soon as it has
  // nodes (their sizes told: canvasSizes.ts).
  const drawn = nodes.length > 0;
  useEffect(() => {
    if (!drawn || !compilerLaid(nodes)) return;
    const place = (at: Map<string, { x: number; y: number }>) => {
      const ns = nodes.map((n) => ({ ...n, position: at.get(n.id) ?? n.position }));
      const clean = !viewing && savedKey === savedKeyOf(nodes, edges, settings, source);
      restoring.current = true;
      setNodes(ns);
      if (clean) setSavedKey(savedKeyOf(ns, edges, settings, source));
      requestAnimationFrame(() => void fitView({ padding: 0.1 }));
    };
    if (!(BACKGROUND && nodes.length > BIG_CANVAS)) {
      place(tidyPositions(measuredNow(), edges));
      return;
    }
    let on = true;
    setLaying(true);
    const h = requestTidied(measuredNow(), edges, { flow: flowName ?? undefined });
    when(
      h,
      (at) => {
        if (!on) return;
        place(at);
        setLaying(false);
      },
      () => on && setLaying(false),
    );
    return () => {
      on = false;
      h.release();
      setLaying(false);
    };
    // Only a newly drawn canvas is looked at; the rest is read as of then.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [drawn, nodes]);

  // ── Tabs: one per open flow (useTabs.ts) ──────────────────────────────────────────────────
  // Save and close saves the tab as it is then (useSavedFlows's onSave, below, as of the render).
  const saveNow = useRef<() => Promise<{ name: string; key: string } | null>>(async () => null);
  const { tabIds, activeId, stash, captureTab, showTab, switchTab, tabOf, closeTab, closed, reopen } = useTabs({
    flow,
    setFlow,
    live,
    dirty,
    getViewport,
    setViewport,
    history,
    restoring,
    bump,
    idRef,
    beforeView,
    viewDoc,
    setNodes,
    setEdges,
    resetProjectionView,
    showCanvas: () => setPage("canvas"),
    choose: dialog.choose,
    save: () => saveNow.current(),
  });
  // Kept with the tab it was drawn for, and read as that tab's or nothing: a tab just shown
  // never draws the steps of the tab left (they are cleared by an effect, a render later).
  const [drawnFor, setDrawnFor] = useState<{ tab: typeof activeId; nodes: PrimitiveNodeType[]; edges: Edge[] } | null>(null);
  const shownTab = useRef(activeId);
  shownTab.current = activeId;
  const setCandidate = useCallback((d: { nodes: PrimitiveNodeType[]; edges: Edge[] } | null) => setDrawnFor(d && { tab: shownTab.current, ...d }), []);
  const candidate = drawnFor !== null && drawnFor.tab === activeId ? drawnFor : null;
  const tabFromDocument = useCallback((name: string | null, doc: FlowDocument, saved: boolean, savedAt: number | null = null) => tabFromDoc(name, doc, saved, ev, savedAt), [ev]);
  // What the work area shows: the page asked for; in the editor, its Home tab when asked for or
  // with no flow open.
  const shown: AppPage = page === "canvas" && (route.kind === "editor-home" || tabIds.length === 0) ? "editor-home" : page;

  // "New" from the menu: a clean, untitled canvas in a tab of its own, named when it is first
  // saved (or deployed). `nonce` makes each New fire.
  useEffect(() => {
    if (!pendingNew) return;
    showTab(null, freshTab(null));
    // Only a new request opens a tab, not the callbacks changing.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [pendingNew]);

  // Open a saved flow: in its tab when it is open already (`reload`: replace that tab's canvas
  // with the saved copy, asking first if it has unsaved changes), else in a new tab.
  const onOpenFlow = useCallback(
    async (rec: FlowRecord, reload = false) => {
      const open = tabOf(rec.name);
      if (open !== null && !reload) {
        switchTab(open);
        return true;
      }
      const current = open === null ? null : open === activeId ? captureTab() : stash.current.get(open);
      if (current?.dirty && !(await dialog.confirm(`Discard your unsaved changes to "${rec.name}" and reload the saved copy?`, "Reload saved"))) {
        return false;
      }
      showTab(open, tabFromDocument(rec.name, rec.document, true, rec.saved_at_epoch_seconds));
      return true;
    },
    [tabOf, switchTab, activeId, captureTab, dialog, showTab, tabFromDocument],
  );

  // What a node does (NodeDocs.tsx): core's text for a primitive, the template's, or a holon's
  // said from what it is, with how many nodes it holds.
  const describeNode = useMemo(
    () =>
      nodeDescriber(docs, (hash) => {
        try {
          const u = ev.get_unit(hash) as WUnit;
          return u.body.kind === "Composite" ? u.body.children.length : null;
        } catch {
          return null;
        }
      }),
    [docs, ev],
  );

  const byName = useMemo(() => {
    const m = new Map<string, WUnit>();
    for (const u of catalog) {
      const n = primitiveName(u);
      if (n) m.set(n, u);
    }
    return m;
  }, [catalog]);

  // Saving it, the saved flows around it, and updating a holon placed from one (useSavedFlows.ts).
  // What the canvas derives is worked out below; a save reads it as of the last render.
  const derivedNow = useRef<DerivedServer | null>(null);
  const derivedSettledNow = useRef<() => Promise<DerivedServer | null>>(async () => derivedNow.current);
  const { savedFlows, onSave } = useSavedFlows({
    refreshOn: page === "canvas" ? savedKey : null,
    flowName,
    setFlowName,
    nodes,
    edges,
    settings,
    derived: () => derivedSettledNow.current(),
    source,
    getViewport,
    ev,
    dialog,
    setSavedKey,
    setSavedOnServer,
    savedAt: flow.savedAt,
    setSavedAt,
    notify: toast,
  });
  saveNow.current = onSave;
  // The marketplace: its listings in the palette, publishing from the flows page (useMarketplace.ts).
  const market = useMarketplace({ refreshOn: page === "canvas" || page === "flows" ? page : null, ev, dialog });

    // A flow other saved flows place as a node: they keep the version they placed, but say what
    // this save takes away from them should they update.
  // A sample (holon-author's samples.rs) opens as an unsaved copy under its own name, in a tab of its own:
  // saving it keeps it. A tab of that name already open is replaced only when confirmed.
  const onOpenSample = useCallback(
    async (sample: Sample) => {
      const open = tabOf(sample.name);
      if (open !== null && !(await dialog.confirm(`"${sample.name}" is open in a tab. Replace it with the sample? Its unsaved changes are lost.`, "Replace"))) {
        return;
      }
      showTab(open, tabFromDocument(sample.name, buildSample(sample, ev), false));
    },
    [tabOf, dialog, showTab, tabFromDocument, byName, variadic, ev],
  );
  // A flow's text (imported on the flows page, or a flow in the manual) opens as an unsaved copy
  // in a tab of its own; why it can't, else null.
  const openText = useCallback(
    (text: string): string | null => {
      try {
        const { name, doc } = compileHolon(text, ev);
        showTab(null, tabFromDocument(name, doc, false));
        return null;
      } catch (e) {
        return e instanceof Error ? e.message : String(e);
      }
    },
    [ev, showTab, tabFromDocument],
  );

  const onDragOver = useCallback((e: DragEvent<HTMLDivElement>) => {
    e.preventDefault();
    e.dataTransfer.dropEffect = "move";
  }, []);

  const onDrop = useCallback(
    (e: DragEvent<HTMLDivElement>) => {
      e.preventDefault();
      const name = e.dataTransfer.getData(DND_MIME);
      if (viewing || refusedByLock()) return;
      // A holon from the marketplace, once its manifest is seen (useMarketplace.ts).
      if (name.startsWith(MARKET_PREFIX)) {
        const id = name.slice(MARKET_PREFIX.length);
        const position = screenToFlowPosition({ x: e.clientX, y: e.clientY });
        market.place(id, `market-${idRef.current++}`, position).then((placed) => {
          if (placed === null) return;
          if (typeof placed === "string") return setDeployError(placed);
          // Locked since it was dropped: not placed, and said.
          if (editNodes((ns) => ns.concat(placed))) setDeployError("");
          else toast(lockSaid.current);
        });
        return;
      }
      // A saved flow isn't placed as a node for now (Palette.tsx SAVED_NOT_PLACED): a drag from an
      // older page's palette is answered so.
      if (name.startsWith(FLOW_PREFIX)) {
        setDeployError(SAVED_NOT_PLACED);
        return;
      }
      const node = nodeFromPalette(name, byName, variadic, `${name}-${idRef.current++}`, screenToFlowPosition({ x: e.clientX, y: e.clientY }));
      if (!node) return;
      editNodes((ns) => ns.concat(node));
      // A sink placed on a canvas with one trigger is tied to it; with several, it is flagged.
      const triggers = triggersOf(getNodes());
      if (takesTrigger(node) && triggers.length === 1) editEdges((es) => es.concat(tieEdge(node.id, triggers[0])));
    },
    [byName, variadic, screenToFlowPosition, setNodes, setEdges, getNodes, viewing, ev, market],
  );

  // A saved flow's manifest (the flows page), derived from its document as deploying it would:
  // its unit's capabilities from core, plus what its deploy settings ask beyond the defaults.
  const manifestOfDocument = useCallback(
    (doc: FlowDocument) => {
      restoreDocument(doc, ev);
      const port = doc.server?.port ?? DEFAULT_SETTINGS.port;
      const tags = doc.server?.tags ?? [];
      const hash = flowUnitHash(doc.nodes as PrimitiveNodeType[], doc.edges as Edge[], ev, port, doc.server ?? {});
      const server = deriveServer(doc.nodes as PrimitiveNodeType[], doc.edges as Edge[], ev, port, doc.server ?? {});
      const caps = ev.deployed_capability_names(hash) as string[];
      const needs = ev.hosts_needs(hash) as CodeNeeds;
      const first = textSettings(settingsOf(doc.server)).requirements ?? {};
      // Its unrecorded handlers, each an item to approve (the server reads them from the unit).
      const unrecorded = [...server.endpoints.map((e) => ({ label: `${e.method} ${e.path}`, log: e.log })), ...server.clocks, ...server.files, ...server.mails, ...server.feeds, ...server.queues, ...server.actions]
        .filter((h) => h.log === "unrecorded")
        .map((h) => h.label);
      return { items: manifestItems(caps, { ...first, ...needs, unrecorded, tags }), optional: first.optional ?? [], trigger: manifestTrigger(caps) };
    },
    [ev, byName],
  );

  // A saved flow made ready to deploy from its review (ReviewPage.tsx), as deploying it from the
  // canvas would: its units put back, its server derived from them and staged on the server.
  const prepareSaved = useCallback(
    async (_slug: string, doc: FlowDocument) => {
      restoreDocument(doc, ev);
      const server = deriveServer(doc.nodes as PrimitiveNodeType[], doc.edges as Edge[], ev, doc.server?.port ?? DEFAULT_SETTINGS.port, doc.server ?? {});
      if (server.errors.length > 0) throw new Error(server.errors.join("; "));
      if (!server.serverHash) throw new Error("nothing would start a run: it has no route, clock, file handler or action");
      await stageClosure(ev, server.serverHash, new Set());
      return { hash: server.serverHash, document: { ...doc, trace: server.trace } };
    },
    [ev],
  );

  // The server this flow declares, derived from the canvas (canvasOps.deriveServer). Recomputed
  // when the canvas's structure changes, not on moves.
  // A large canvas: what it declares takes seconds to work out, so it is worked out off
  // the page's thread (compiler.ts `requestFacts`), all four facts in one request. Until the
  // answer comes the last ones stay on screen, without a unit and saying why, so nothing deploys
  // or compares against a canvas that is behind.
  const big = BACKGROUND && live.current.nodes.length > BIG_CANVAS;
  // eslint-disable-next-line react-hooks/exhaustive-deps
  const factsOf = useMemo(() => ({}), [canvasKey, ev, byName, settings.port, settings.tags, settings.taint, settings.never_keep]);
  const facts = useCanvasFacts<CanvasFacts>(
    big,
    factsOf,
    () => {
      const { nodes: ns, edges: es } = live.current;
      return requestFacts<CanvasFacts>(() => withUnits({ nodes: ns, edges: es }, ev), settings.port, unitArgs(settings), () => {
        throw new Error("only asked where there is a worker");
      }, { flow: flowName ?? undefined, by: "graph facts" });
    },
    // The units made for these facts off the page: put in when one is read (canvasUnits.ts).
    (f) => unitsCarried(ev, f.built),
    (e) => ({ derived: { ...NOTHING_DERIVED, errors: [WORDS.failedGraph(stoppedSaid(e))] }, caps: null, sent: undefined, marks: {}, failed: e }),
  );
  const laterNow = facts.now;
  const later = facts.last;

  const derivedHere = useMemo(() => {
    if (big) return null;
    const { nodes: ns, edges: es } = live.current;
    return deriveServer(ns, es, ev, settings.port, settings);
    // live.current is read on purpose: canvasKey changes exactly when the structure does.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [big, canvasKey, ev, byName, settings.port, settings.tags, settings.taint, settings.never_keep, settings.deployment]);
  const derived = useMemo(
    (): DerivedServer => derivedHere ?? laterNow?.derived ?? { ...(later?.derived ?? NOTHING_DERIVED), serverHash: null, errors: [WORDS.readingCanvas] },
    [derivedHere, laterNow, later],
  );
  derivedNow.current = derived;
  // What the canvas declares once it is known: at once, but for a large canvas whose facts are
  // still worked out off the page (asked meanwhile, a save waits for them rather than keep the
  // flow without its layout), asked again if they got no answer in time (a save pressed again
  // does what its notice says), and failing as they failed.
  const derivedSettled = useCallback(async (): Promise<DerivedServer> => {
    const failed = await facts.settled({ wait: true });
    if (failed !== undefined) throw failed;
    return derivedNow.current!;
  }, [facts.settled]);
  derivedSettledNow.current = derivedSettled;
  // The same for a deploy, which does not wait while they are worked out (it says so), but asks
  // again where they got no answer in time, as its error says.
  const derivedAgain = useCallback(async (): Promise<DerivedServer> => {
    await facts.settled({ wait: false });
    return derivedNow.current!;
  }, [facts.settled]);

  // What the canvas's flow would ask for, by consent name (null while it doesn't derive): the
  // deploy settings offer each one but its trigger as something it can run without.
  const flowCapsHere = useMemo(() => {
    if (big) return null;
    try {
      const { nodes: ns, edges: es } = live.current;
      if (ns.length === 0) return null;
      const hash = flowUnitHash(ns, es, ev, settings.port, settings);
      return (ev.deployed_capability_names(hash) as string[]).sort();
    } catch {
      return null;
    }
    // live.current is read on purpose, as `derived` above.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [big, canvasKey, ev, byName, settings.port, settings.tags, settings.taint, settings.never_keep, settings.deployment]);
  const flowCaps = big ? (laterNow?.caps ?? later?.caps ?? null) : flowCapsHere;
  const flowCapabilities = useMemo(() => flowCaps ?? [], [flowCaps]);
  // Where the canvas's flow sends each secret it reads, and what is made with it (core's
  // `sent_secrets`): the It may strip says it beside the secret, as the approval will.
  const flowSentHere = useMemo(() => {
    if (big) return undefined;
    try {
      const { nodes: ns, edges: es } = live.current;
      if (ns.length === 0) return undefined;
      return ev.sent_secrets(flowUnitHash(ns, es, ev, settings.port, settings)) as Record<string, string[]>;
    } catch {
      return undefined;
    }
    // live.current is read on purpose, as `flowCaps` above.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [big, canvasKey, ev, byName, settings.port, settings.tags, settings.taint, settings.never_keep, settings.deployment]);
  const flowSent = big ? (laterNow?.sent ?? later?.sent) : flowSentHere;
  // What its code says it needs (core's `hosts_needs`): plain HTTP to a host written `http://`,
  // private addresses for one written as one; the Settings pane shows them, as a deploy infers them.
  // A large canvas's facts are worked out off the page, without these: none shown for one yet.
  const codeNeeds = useMemo<CodeNeeds>(() => {
    if (big) return NO_NEEDS;
    try {
      const { nodes: ns, edges: es } = live.current;
      if (ns.length === 0) return NO_NEEDS;
      return ev.hosts_needs(flowUnitHash(ns, es, ev, settings.port, settings)) as CodeNeeds;
    } catch {
      return NO_NEEDS;
    }
    // live.current is read on purpose, as `flowCaps` above.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [big, canvasKey, ev, byName, settings.port, settings.tags, settings.taint, settings.never_keep, settings.deployment]);
  // The queues it sends to, by name: Try a request says what their messages came to.
  const sendsTo = useMemo(() => flowCapabilities.flatMap((c) => /^QueueSend\("(.*)"\)$/.exec(c)?.[1] ?? []), [flowCapabilities]);
  // What each node does with a secret (a request it is sent in, a write the host refuses, the
  // route's answer), by node id: the canvas marks them.
  const secretMarksHere = useMemo(() => {
    if (big) return NO_MARKS;
    try {
      const { nodes: ns, edges: es } = live.current;
      return ns.length === 0 ? {} : ((ev.secret_marks(ns, es, settings.port, ...unitArgs(settings)) ?? {}) as Record<string, string[]>);
    } catch {
      return {} as Record<string, string[]>;
    }
    // live.current is read on purpose, as `derived` above.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [big, canvasKey, ev, byName, settings.port, settings.tags, settings.taint, settings.never_keep, settings.deployment]);
  const secretMarks = big ? (laterNow?.marks ?? later?.marks ?? NO_MARKS) : secretMarksHere;
  // Nothing would start a run: no route, clock, file, mail, feed or queue handler or action (docs/L4s/triggers-L4.md
  // fork 14). Deploy is greyed, saying what to add. Not said of a canvas that doesn't derive: that
  // has its own error.
  const startsNothing = flowCaps !== null && derived.endpoints.length + derived.clocks.length + derived.files.length + derived.mails.length + derived.feeds.length + derived.queues.length + derived.websockets.length + derived.actions.length === 0;

  // A wire is legal iff the upstream output type and the downstream input type are core-compatible,
  // and the input isn't already fed. The type rule is core's — `compatible` bridges to
  // `validate::compatible`, the canvas never re-decides it (I1). The single-source guard is UI
  // bookkeeping over our own edge state; core's `validate` stays the real gate at projection.
  //
  // srcPort is resolved from `sourceHandle` (P4.7: outputs are a Vec<Port>, symmetric with inputs),
  // the same way dstPort already resolves from `targetHandle` — not just the first output, since a
  // node may eventually declare more than one.
  const isValidConnection = useCallback(
    (c: Connection | Edge): boolean => {
      const source = getNode(c.source);
      const target = getNode(c.target);
      if (!source || !target) return false;
      const srcPort = source.data.outputs.find((p) => p.name === c.sourceHandle);
      const dstPort = target.data.inputs.find((p) => p.name === c.targetHandle);
      if (!srcPort || !dstPort) return false;
      const alreadyFed = getEdges().some(
        (e) => e.target === c.target && e.targetHandle === c.targetHandle,
      );
      if (alreadyFed) return false;
      return compatible(srcPort.ty, dstPort.ty);
    },
    [getNode, getEdges],
  );

  // The wire carries a type: colour it by the upstream output's hue — the same legend the ports use.
  // Resolved from `sourceHandle`, the same as isValidConnection above — not always the first output.
  const onConnect = useCallback(
    (c: Connection) => {
      if (viewing || refusedByLock()) return;
      const srcPort = getNode(c.source)?.data.outputs.find((p) => p.name === c.sourceHandle);
      const srcTy = srcPort?.ty ?? null;
      const edge = { ...c, style: { stroke: outputColor(srcTy), strokeWidth: 1.6 } };
      editEdges((es) => addEdge(edge, es));
    },
    [getNode, setEdges, viewing],
  );

  // ── Projection ────────────────────────────────────────────────────────────────────────────────
  // On demand, turn the wired canvas into a real core composite and show its content hash. The editor
  // only marshals STRUCTURE — children by index, edges by index, handle name → port index — then
  // hands it to core's default_spec + derive_and_freeze (behind Evaluator.project), which derive the
  // boundary, validate, and freeze. The editor re-decides none of it (one decider). Cosmetic move ⇒
  // same hash; rewire ⇒ new hash; an ambiguous or invalid graph ⇒ a surfaced error, never a guess.
  //
  // A composite's promoted inputs (`ports`) and the values currently supplied for them (`values`,
  // same length/order, `null` = unsupplied) are held alongside the frozen preimage (`pre`) so a
  // boundary field's onChange can re-eval without re-projecting. `source[i]` is which PLACED NODE
  // promoted input `i` actually came from — read directly off the composite's own boundary edges
  // (`from_child === BOUNDARY`), not guessed: core already computes this mapping and returns it,
  // the editor just wasn't reading `composite.body` before. A CLOSED composite is just the
  // zero-input case of this same shape — `ports: []`, nothing special-cased.
  //
  // `outputs`/`resultSource`/`results` are the exact dual, on the output side (P4.3, fork 2):
  // `default_spec` now proposes every free output automatically, so `results` may hold several
  // values, not one — a composite with zero free outputs is likewise just the empty case of this
  // same shape (`outputs: []`), not an error state.

  // ── Deploy / manage (holon-server) ──────────────────────────────────────────────────────
  // Everything above this point (project, group, expand, inspect) is purely local — an
  // in-browser wasm workspace. Deploying talks to holon-server, over plain HTTP, localhost-only.
  const { deployments, listError, refresh: refreshDeployments } = useDeployments(page);
  // What waits for a person (approvals.ts): Approvals lists it, the nav counts it.
  const approvals = useApprovals(deployments, { shown: page === "approvals" || page === "home" || page === "flow", asks: page === "approvals", listError });
  const { onWaiting } = start;
  // With the approvals among the runs waiting that are this person's to decide (decisions.ts).
  // And the access changes waiting for people that are theirs to decide (access.ts), when they
  // may decide one (can.tsx: approving one asks people.assign on the host): changes, as versions are.
  const hostCan = useCan();
  const deciding = useMemo(() => toDecide(approvals.runs ?? []), [approvals.runs]);
  const accessDeciding = useMemo(
    () => (hostCan.holds("approveAccess") ? changesToDecide(approvals.access ?? [], me.name) : 0),
    [approvals.access, hostCan, me.name],
  );
  useEffect(
    () => onWaiting({ changes: approvals.approvals.length + accessDeciding, runs: deciding }),
    [approvals.approvals.length, accessDeciding, deciding, onWaiting],
  );
  // Deploying it (useDeployFlow.ts); running, pausing or stopping it is its page's.
  const { deployedEntry, outOfDate, waitingVersion, deployBusy, secretNames, onDeployFlow } = useDeployFlow({
    flowName,
    setFlowName,
    nodes,
    live,
    derived,
    settled: derivedAgain,
    flowCapabilities,
    settings,
    ask: flow.ask,
    onAskSent: () => setAsk(null),
    source,
    getViewport,
    ev,
    dialog,
    deployments,
    refreshDeployments,
    setError: setDeployError,
    onDeployed: (name) => {
      // Deployed, it is tried next.
      bottom.open("try");
      toast(`Deployed ${name}.`, "ok", { label: "Open the flow", to: { kind: "flow", slug: name, tab: "status" } });
    },
    onProposedSave: (at) => {
      setSavedOnServer(true);
      setSavedAt(at);
    },
  });
  // What the editor's buttons need (can.tsx): saving and deploying, of any flow as their routes
  // ask it (hostCan; an agent's deploy is a proposal); ticking and calling it, on it.
  const canFlow = useCan(flowName);

  // The It may strip (MayStrip.tsx): the draft's manifest, as the server will read it, beside the
  // deployed version's, read again when another version is deployed. Worked out when the canvas's
  // structure changes, as the unit it compiles to does.
  const draftItems = useMemo(() => {
    if (flowCaps === null) return null;
    const handlers = [...derived.endpoints.map((e) => ({ label: `${e.method} ${e.path}`, log: e.log })), ...derived.clocks, ...derived.files, ...derived.actions];
    const unrecorded = handlers.filter((h) => h.log === "unrecorded").map((h) => h.label);
    // Under the settings its deploy would run it under: changed here, its deployment's, or (a
    // first deploy) what the text says; and what its code needs.
    const under = flow.ask ?? (deployedEntry ? deploymentSettings(deployedEntry) : textSettings(settings));
    const plain = [...new Set([...(under.requirements?.plain_http ?? []), ...codeNeeds.plain_http])];
    return manifestItems(flowCaps, { ...under.requirements, plain_http: plain, private_addresses: under.requirements?.private_addresses === true || codeNeeds.private_addresses, unrecorded, tags: settings.tags });
  }, [flowCaps, derived, settings, flow.ask, deployedEntry, codeNeeds]);
  const deployedUnit = deployedEntry?.unit;
  const [deployedItems, setDeployedItems] = useState<{ unit: string; items: string[] } | null>(null);
  useEffect(() => {
    if (!flowName || !deployedUnit) return;
    let fresh = true;
    getManifest(flowName).then(
      (m) => fresh && setDeployedItems({ unit: deployedUnit, items: m.items }),
      () => fresh && setDeployedItems(null),
    );
    return () => {
      fresh = false;
    };
  }, [flowName, deployedUnit]);
  const mayItems = useMemo(() => {
    if (draftItems === null) return null;
    return mayDiff(draftItems, deployedUnit && deployedItems?.unit === deployedUnit ? deployedItems.items : null);
  }, [draftItems, deployedUnit, deployedItems]);
  // What this version would ask for that the deployed one doesn't: the Inspector marks it.
  const freshItems = useMemo(() => new Set((mayItems ?? []).filter((m) => m.change === "new").map((m) => m.item)), [mayItems]);
  // Replay the draft (the bottom pane's): its unit staged, then run on the deployed flow's newest
  // 20 runs, as the Review replays a version.
  const replayDraft = useCallback(
    async (slug: string, unit: string) => {
      // A large canvas's unit was worked out off the page: what came with its facts is put in.
      await stageHeld(ev, unit);
      return replayVersion(slug, unit, 20);
    },
    [ev],
  );

  // ── Modes: view a deployment, edit the flow (useModeSwitch.ts) ───────────────────────────
  const { onView, onMode } = useModeSwitch({
    flow,
    ev,
    deployments,
    tabs: { activeId, stash, captureTab, showTab, tabOf },
    tabFromDocument,
    canvas: { beforeView, viewDoc, history, restoring, setNodes, setEdges, setViewport, bump },
    setters: { setViewing, setViewTrace, setInspectNode, setSelectedRun, setStep },
    setError: setDeployError,
  });

  // ── The address and the editor's flow (routes.ts) ─────────────────────────────────────────
  // `#editor.<slug>[.view[.run-<seq>]]` says which flow the editor shows, and how. Asked for (a
  // link, Back, a reload), the editor goes there: to its tab, else its saved copy, else its
  // deployment. Changed here (a tab picked, view mode, a run), the address follows, replaced
  // rather than added to, so Back leaves the editor rather than stepping through its clicks.
  // While a place asked for is being reached, the address waits for it. An address written so is
  // never gone to (useHashRoute.ts): `here` may have moved on before it rendered (back in edit
  // while it said a run of view mode), and going there would undo that.
  const here = useMemo<Extract<Route, { kind: "editor" }>>(
    () => ({ kind: "editor", slug: flow.viewing ?? flow.name, view: flow.viewing !== null, seq: flow.viewing !== null ? (flow.selectedRun?.seq ?? null) : null }),
    [flow.viewing, flow.name, flow.selectedRun],
  );
  const hereNow = useRef(here);
  hereNow.current = here;
  const reaching = useRef(false);
  const [reached, setReached] = useState(0);
  const routeKey = format(route);
  useEffect(() => {
    if (route.kind !== "editor" || route.slug === null || routeFromReplace || same(route, hereNow.current)) return;
    const want = route;
    const slug = want.slug!;
    const at = hereNow.current;
    reaching.current = true;
    (async () => {
      if (want.view) return onView(slug, want.seq ?? undefined);
      if (at.slug === slug && at.view) return onMode("edit");
      const open = tabOf(slug);
      if (open !== null) return switchTab(open);
      // What it is now, asked of the server (reopen.ts): the page's own lists may not have come yet.
      const found = await reopening(slug);
      if (found.kind === "saved") return void (await onOpenFlow(found.flow));
      if (found.kind === "deployed") return onView(slug);
      toast(nothingToReopen(slug, samples().find((s) => s.name === slug)?.title), "bad");
    })()
      .catch((e: unknown) => toast(e instanceof Error ? e.message : String(e), "bad"))
      .finally(() => {
        reaching.current = false;
        setReached((n) => n + 1);
      });
    // Only a new address is gone to: the callbacks change with every tab.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [routeKey]);
  const hereKey = format(here);
  useEffect(() => {
    if (reaching.current) return;
    // No flow open (the last tab closed): the editor shows its Home, and the address says so.
    if (shown === "editor-home" && route.kind === "editor") return navigate({ kind: "editor-home" }, { replace: true });
    if (shown !== "canvas") return;
    if (route.kind === "editor" && same(route, here)) return;
    navigate(here, { replace: true });
    // The address is written from where the editor is, not from what it is told.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [hereKey, routeKey, shown, reached]);

  // View mode: the run replayed on its version's canvas, stepping, flow state, and the panes
  // (useViewMode.tsx).
  const view = useViewMode({
    flow,
    setSelectedRun,
    setStep,
    setInspectNode,
    setViewTrace,
    setViewUnit,
    nodes,
    edges,
    live,
    canvasKey,
    setNodes,
    setEdges,
    restoring,
    viewDoc,
    ev,
    deployments,
    showValues: paneShown("values"),
    fitView,
  });

  // The panes (gaps-web.md G17): the canvas and the text, one of them always shown; the
  // Inspector; in view mode the values beside each output and the runs below.
  const canvasShown = paneShown("canvas");
  const toggleCanvas = () => {
    if (canvasShown && !textPane.open) textPane.toggle();
    showPane("canvas", !canvasShown);
  };
  const toggleText = () => {
    if (textPane.open && !canvasShown) showPane("canvas", true);
    textPane.toggle();
  };
  const canView = deployedEntry !== undefined;
  // On a phone (styles.css, under 560 px) the editor shows one pane at a time: the switcher in its
  // bar picks which, opening it when it is closed.
  const [onePane, setOnePane] = useState<OnePane>("canvas");
  const showOnePane = (p: OnePane) => {
    setOnePane(p);
    if (p === "canvas" && !canvasShown) showPane("canvas", true);
    if (p === "text" && !textPane.open) textPane.toggle();
    if (p === "inspector" && !inspectorOpen) onInspectorOpen(true);
    if (p === "bottom" && !bottomShown) onBottomShown(true);
  };

  // The flow's keys (keymap.ts): saved and deployed while it is edited, from the text too; its
  // mode and panes; its values and runs shown or hidden while viewed. Stepping is the bottom
  // pane's (ViewPanes.tsx).
  useKeys(
    "editor",
    {
      "ctrl+s": () => void onSave(),
      "ctrl+d": () => void onDeployFlow(),
    },
    { enabled: shown === "canvas" && !viewing, whileTyping: ["ctrl+s", "ctrl+d"] },
  );
  // The tab before or after, wrapping.
  const tabBeside = (by: 1 | -1) => {
    if (tabIds.length < 2) return false;
    const at = tabIds.indexOf(activeId);
    switchTab(tabIds[(at + by + tabIds.length) % tabIds.length]);
  };
  useKeys("tabs", { "[": () => tabBeside(-1), "]": () => tabBeside(1) }, { enabled: shown === "canvas" });
  useKeys(
    "editor",
    {
      e: () => (viewing ? onMode("edit") : canView ? onMode("view") : false),
      c: toggleCanvas,
      x: toggleText,
      i: () => onInspectorOpen(!inspectorOpen),
      b: () => onBottomShown(!bottomShown),
    },
    { enabled: shown === "canvas" },
  );
  useKeys("view", { v: () => showPane("values", !paneShown("values")) }, { enabled: shown === "canvas" && viewing !== null });

  // ── The command palette (ui/CommandPalette.tsx): Ctrl+K or / ─────────────────────────────
  // Its entries are what there is now: the pages, every deployed or saved flow and its tabs, the
  // flow edited's actions, the newest runs and the runs waiting for this person, the samples, the
  // looks, the host's actions; a number typed, that run of each deployed flow.
  const { finding, onFinding: setFinding } = start;
  const decidable = useMemo(
    () =>
      (approvals.runs ?? []).flatMap(({ slug, run }) =>
        run.waiting.some((w) => yourSteps(w).length > 0) ? [{ slug, runId: run.run_id }] : [],
      ),
    [approvals.runs],
  );
  const paletteRuns = usePaletteRuns(finding, decidable);
  const byNumber = useCallback(
    (seq: number): Command[] => deployments.map(({ slug }) => ({ label: `run #${seq} of ${slug}`, kind: "run", run: () => navigate({ kind: "run", slug, seq }) })),
    [deployments, navigate],
  );
  // The name at the text's cursor, for the Inspector (TextPane's onInspect).
  const [word, setWord] = useState<Inspected | null>(null);
  const editing = shown === "canvas" && !viewing;
  const commands = useMemo<Command[]>(() => {
    if (!finding) return [];
    const go = (to: Route) => () => navigate(to);
    const name = flowName || "this flow";
    const out: Command[] = [];
    if (editing) {
      out.push({ label: `Save ${name}`, kind: "this flow", run: () => void onSave() });
      out.push({ label: `Deploy ${name}`, kind: "this flow", run: () => void onDeployFlow() });
      out.push({ label: `Format ${name}`, kind: "this flow", run: () => askTextOpening({ do: "format" }) });
      // Called, not named: runCheck is declared below, and naming it here, on a render that opens
      // the editor with the palette up, threw before it was (and blanked the page).
      out.push({ label: `Check ${name}`, kind: "this flow", run: () => runCheck() });
    }
    const places: [string, Route][] = [
      ["Overview", { kind: "overview" }],
      ["Approvals", { kind: "approvals", tab: "deploys" }],
      ["Flows", { kind: "flows" }],
      ["Editor", { kind: "editor", slug: null, view: false, seq: null }],
      ["Library", { kind: "library", tab: "samples" }],
      ...(pages.resources ? ([["Resources", { kind: "resources", tab: "databases" }]] as [string, Route][]) : []),
      ...(pages.people === "everyone"
        ? ([["People and access", { kind: "people", tab: "people" }]] as [string, Route][])
        : pages.people === "owned"
          ? ([["Your agents and services", { kind: "people", tab: "people" }]] as [string, Route][])
          : []),
      ...(pages.policy ? ([["Policy", { kind: "policy" }]] as [string, Route][]) : []),
      ["Docs", { kind: "docs", page: null, anchor: null }],
      ["Getting started", { kind: "start" }],
    ];
    for (const [label, to] of places) out.push({ label, kind: "page", run: go(to) });
    const deployed = new Set(deployments.map((d) => d.slug));
    for (const { slug } of deployments) {
      out.push({ label: slug, kind: "flow", run: go({ kind: "flow", slug, tab: "status" }) });
      for (const tab of ["runs", "logs", "history", "state", "settings"] as const) out.push({ label: `${slug} ${tab}`, kind: "flow", run: go({ kind: "flow", slug, tab }) });
      out.push({ label: `Edit ${slug}`, kind: "flow", run: go({ kind: "editor", slug, view: false, seq: null }) });
      out.push({ label: `View ${slug}`, kind: "flow", run: go({ kind: "editor", slug, view: true, seq: null }) });
    }
    for (const f of savedFlows) if (!deployed.has(f)) out.push({ label: `Edit ${f}`, kind: "saved", run: go({ kind: "editor", slug: f, view: false, seq: null }) });
    out.push({ label: "New draft", kind: "editor", run: start.onNew });
    for (const q of approvals.queue) if (q.version !== null) out.push({ label: `Approve ${q.slug} v${q.version}`, kind: "review", run: go({ kind: "review", slug: q.slug, version: q.version }) });
    // A run waiting for this person goes to its row on Approvals.
    for (const w of paletteRuns.deciding) {
      out.push({
        label: w.seq === null ? `approve a run of ${w.slug}` : `approve run #${w.seq} of ${w.slug}`,
        kind: "waits for you",
        run: () => {
          pick(WAITING_LIST, waitingKey(w.slug, w.runId));
          navigate({ kind: "approvals", tab: "runs" });
        },
      });
    }
    for (const l of paletteRuns.latest)
      out.push({ label: `run #${l.seq} of ${l.slug}`, kind: l.failed ? "run, failed" : l.waited ? "run, waited" : "run", run: go({ kind: "run", slug: l.slug, seq: l.seq }) });
    for (const s of samples()) out.push({ label: `New from ${s.title}`, kind: "sample", run: () => void onOpenSample(s) });
    for (const theme of ["auto", "light", "dark"] as const) out.push({ label: `Theme: ${theme}`, kind: "look", run: () => start.onPrefs({ ...start.prefs, theme }) });
    out.push({ label: "Interface: Clean", kind: "look", run: () => start.onPrefs({ ...start.prefs, ui: "clean" }) });
    out.push({ label: "Interface: Terminal", kind: "look", run: () => start.onPrefs({ ...start.prefs, ui: "terminal" }) });
    out.push({ label: "Keys", kind: "help", run: start.showKeys });
    out.push({ label: "Check the run log", kind: "action", run: () => void checkRunLog(toast) });
    out.push({ label: "Sign out", kind: "action", run: () => void leave() });
    return out;
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [finding, editing, flowName, deployments, savedFlows, me.role, me.kind, start.prefs, approvals.queue, paletteRuns, pages]);
  // Check: the text's mistakes now, in Problems, and the cursor on the first.
  const runCheck = () => {
    const first = bottom.check();
    if (first) goToProblem(first);
  };
  const goToProblem = (p: Problem) => askTextOpening({ do: "line", line: p.line, at: p.from });
  // The text is opened for a `:12` or `:fmt` asked while it is closed, and asked once it is there.
  const askTextOpening = (ask: TextAsk) => {
    if (askText(ask)) return;
    if (!textPane.open) textPane.toggle();
    let tries = 0;
    const again = () => {
      if (!askText(ask) && ++tries < 20) setTimeout(again, 25);
    };
    setTimeout(again, 0);
  };
  const onColon = (c: ColonCommand): string | null => {
    switch (c.kind) {
      case "line":
      case "fmt":
        if (shown !== "canvas") return "open a flow in the editor first";
        askTextOpening(c.kind === "line" ? { do: "line", line: c.line } : { do: "format" });
        return null;
      case "check":
        if (!editing) return "edit a flow first";
        runCheck();
        return null;
      case "call":
        // The request tester, the bottom pane's Try a request.
        if (!editing) return "edit a flow first";
        bottom.open("try");
        setTimeout(() => document.querySelector<HTMLInputElement>('[aria-label="request path"]')?.focus(), 0);
        return null;
      case "save":
      case "deploy":
        if (!editing) return "edit a flow first";
        void (c.kind === "save" ? onSave() : onDeployFlow());
        return null;
      case "new":
        start.onNew();
        return null;
      case "restore":
        if (!viewing) return "view a deployed flow first";
        navigate({ kind: "flow", slug: viewing, tab: "history" });
        return null;
      case "keys":
        start.showKeys();
        return null;
      case "theme":
        start.onPrefs({ ...start.prefs, theme: c.theme });
        return null;
    }
  };

  const onProject = useCallback(() => {
    if (refusedByLock()) return;
    const result = projectCanvas(nodes, edges, ev, canvasKey);
    if (result.ok) {
      setProjection(result.projection);
      setProjError("");
      setErrorNodeIds(new Set());
    } else {
      setProjection(null);
      setProjError(result.message);
      setErrorNodeIds(new Set(result.nodeIds));
    }
  }, [nodes, edges, ev, canvasKey, byName]);

  // Group the current selection into one placed composite node (P4.3.1). React Flow's own
  // selection (shift-click / drag-box) is already live and already used for delete.
  const onGroup = useCallback(() => {
    if (refusedByLock()) return;
    const selected = nodes.filter((n) => n.selected);
    if (selected.length < 2) return; // mirrors the button's own disabled guard, defensively
    const result = groupSelection(selected, edges, ev, () => idRef.current++);
    if (result.ok) {
      const selectedIds = new Set(selected.map((n) => n.id));
      editNodes((ns) => [...ns.filter((n) => !selectedIds.has(n.id)), result.node]);
      editEdges(result.edges);
      setProjError("");
      setErrorNodeIds(new Set());
    } else {
      setProjError(result.message);
      setErrorNodeIds(new Set(result.nodeIds));
    }
  }, [nodes, edges, ev, setNodes, setEdges, byName]);

  // Expand the one selected composite back into its children, one level.
  // What each composite has been called on this editor's canvases, by hash: a unit keeps no
  // names, so a composite found inside another (expanding or ungrouping it) takes its name from
  // here, e.g. a "slugify" grouped into something bigger stays "slugify" inside it.
  // Saved and deployed with the flow, and learnt back on open (docUnits.ts).
  useEffect(() => {
    for (const n of nodes) if (n.data.body.kind === "Composite") rememberName(n.data.body.hash, n.data.name);
  }, [nodes]);

  // Ungroup a composite: replace it with the nodes inside it, here (canvasOps.expandComposite).
  const ungroup = useCallback((id: string) => {
    if (refusedByLock()) return;
    const target = live.current.nodes.find((n) => n.id === id);
    if (!target || target.data.body.kind !== "Composite") return;
    const result = expandComposite(target, live.current.edges, ev, () => idRef.current++, knownNames());
    if (result.ok) {
      editNodes((ns) => [...ns.filter((n) => n.id !== target.id), ...result.nodes]);
      editEdges(result.edges);
      setProjError("");
      setErrorNodeIds(new Set());
    } else {
      setProjError(result.message);
    }
  }, [ev, byName, variadic, setNodes, setEdges]);

  // Look inside a composite: its inner flow on a canvas of its own, over this one
  // (useCompositeOverlay.tsx). While it is open, undo and redo are its own.
  const nextId = useCallback(() => idRef.current++, []);
  const compositeOverlay = useCompositeOverlay({
    live,
    ev,
    byName,
    variadic,
    nextId,
    viewing: viewing !== null,
    run: { selectedRun: flow.selectedRun, viewTrace: flow.viewTrace },
    closeOn: activeId,
    setNodes: editNodes,
    setEdges: editEdges,
    refused: () => lockSaid.current,
    locked: () => textAhead.current,
    onMessage: toast,
    onError: setProjError,
  });
  const expandNode = compositeOverlay.expand;
  overlayOpen.current = compositeOverlay.open;
  // A sink's quick fix: tie its trigger to the one picked.
  const tie = useCallback(
    (id: string, trigger: { id: string; output: string }) => editEdges((es) => (es.some((e) => e.target === id && e.targetHandle === "trigger") ? es : es.concat(tieEdge(id, trigger)))),
    [setEdges],
  );
  const nodeActions = useMemo(() => ({ expandComposite: expandNode, ungroup, tie }), [expandNode, ungroup, tie]);

  const onExpand = useCallback(() => {
    if (refusedByLock()) return;
    const selected = nodes.filter((n) => n.selected);
    if (selected.length !== 1) return; // mirrors the button's own disabled guard, defensively
    const target = selected[0];
    if (target.data.body.kind !== "Composite") return;
    ungroup(target.id);
  }, [nodes, ungroup]);

  // The node the Inspector shows: in view mode the one clicked or stepped to, otherwise the one
  // selected (none when several are). Its unit (via unitFor, as project and group resolve it) is
  // what the unit tab descends into, read only.
  const picked = nodes.filter((n) => n.selected);
  const inspected = viewing ? (nodes.find((n) => n.id === flow.inspectNode) ?? null) : picked.length === 1 ? picked[0] : null;
  // The inspected node's line in the flow as text (docs/LANGUAGE.md): the canvas printed through
  // the language, so a node is read as the expression it is part of.
  // Printed off the page's thread (compiler.ts), once per canvas: every node's line is in it.
  const linesKey = `${canvasKey}\u0000${JSON.stringify(flow.settings)}\u0000${flowName ?? ""}`;
  const [printedLines, setPrintedLines] = useState<{ key: string; said: { text: string; lines: Record<string, number> } | null } | null>(null);
  const inspecting = inspected !== null;
  useEffect(() => {
    if (!inspecting || printedLines?.key === linesKey) return;
    const h = printLinesLater(flowName, { nodes: nodes as unknown[], edges: edges as unknown[], server: flow.settings }, ev, { flow: flowName, label: flowName ? `write ${flowName} as text` : "write the text", by: "inspector: the node's line" });
    let on = true;
    when(
      h,
      (said) => on && setPrintedLines({ key: linesKey, said }),
      // A canvas that can't be printed (unfinished, say) has no line to show.
      () => on && setPrintedLines({ key: linesKey, said: null }),
    );
    return () => {
      on = false;
      h.release();
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [inspecting, linesKey, ev]);
  const inspectedSource = useMemo(() => {
    const said = inspected && printedLines?.key === linesKey ? printedLines.said : null;
    const line = said && inspected ? said.lines[inspected.id] : undefined;
    return said && line ? { line, text: said.text.split("\n")[line - 1] ?? "" } : null;
  }, [inspected, printedLines, linesKey]);
  // What the inspected node lets the flow do, in edit mode: its unit's capabilities as the
  // manifest says them, each marked when it is new against the deployed version (mayHere.ts).
  const inspectedMay = useMemo((): MayHere[] | null => {
    if (!inspected || viewing) return null;
    try {
      const caps = (ev.capability_names(unitFor(inspected, ev)) as string[]).sort();
      const fresh = new Set((mayItems ?? []).filter((m) => m.change === "new").map((m) => m.item));
      return manifestItems(caps).map((item) => ({ item, said: describeItem(item), isNew: fresh.has(item) }));
    } catch {
      return null;
    }
  }, [inspected, viewing, ev, mayItems]);
  const inspectedUnit = useMemo(() => {
    if (!inspected) return null;
    try {
      return <UnitTree hash={unitFor(inspected, ev)} ev={ev} />;
    } catch (err) {
      return <div style={{ color: "var(--bad)" }}>{err instanceof Error ? err.message : String(err)}</div>;
    }
  }, [inspected, ev]);

  // A boundary field changed: update its slot and re-eval live. Safe to be reactive (unlike
  // projecting itself) because a boundary value is never part of the composite's hash — it's a
  // pure eval-time argument, not identity — so there is no "cosmetic move" noise to avoid here.
  const setBoundaryValue = useCallback(
    (index: number, value: WValue | null) => {
      setProjection((p) => {
        if (!p) return p;
        const values = p.values.map((v, i) => (i === index ? value : v));
        let results: (WValue | null)[];
        try {
          results = ev.eval(p.pre, values) as (WValue | null)[];
        } catch {
          // Past its step budget: nothing comes out, as on the server.
          results = p.outputs.map(() => null);
        }
        return { ...p, values, results };
      });
    },
    [ev],
  );

  // Exclude one currently-exposed output and re-freeze (canvasOps.excludeProjectedOutput).
  const excludeOutput = useCallback(
    (index: number) => setProjection((p) => (p ? excludeProjectedOutput(p, index, ev) : p)),
    [ev],
  );

  // Purely a rendering decoration for React Flow — never touches the underlying `nodes` state
  // that onProject/onDrop read and write, so flagging a node as errored has zero effect on
  // hashing or identity (the same "cosmetic vs. structural" line I5 already draws elsewhere).
  // In view mode the run decorates them instead (useViewMode).
  // While the text typed is checked, its steps are what is drawn (not what is edited or kept).
  const typedNodes = candidate && !viewing ? candidate.nodes : nodes;
  const typedEdges = candidate && !viewing ? candidate.edges : edges;
  const decoratedNodes = useMemo(() => {
    if (viewing) return view.viewNodes;
    // A sink nothing triggers, on a canvas with a trigger: flagged, a fix for each trigger.
    const untied = untiedSinks(typedNodes, typedEdges);
    const triggers = untied.size > 0 ? triggersOf(typedNodes) : [];
    const marked = Object.keys(secretMarks).length > 0;
    if (errorNodeIds.size === 0 && untied.size === 0 && !marked) return typedNodes;
    return typedNodes.map((n) => {
      const flags = {
        ...(errorNodeIds.has(n.id) ? { error: true } : {}),
        ...(untied.has(n.id) ? { untied: triggers } : {}),
        ...(secretMarks[n.id] ? { secretSinks: secretMarks[n.id] } : {}),
      };
      return Object.keys(flags).length > 0 ? { ...n, data: { ...n.data, ...flags } } : n;
    });
  }, [typedNodes, typedEdges, errorNodeIds, viewing, view.viewNodes, secretMarks]);

  // Trigger wires are drawn lighter than data wires (canvasOps.lighterTriggers).
  const decoratedEdges = useMemo(() => lighterTriggers(viewing ? view.viewEdges : typedEdges, typedNodes), [viewing, view.viewEdges, typedEdges, typedNodes]);

  // The flow's text beside the canvas (useTextPane.ts, TextPane.tsx), and in view mode the run
  // shown in it.
  const replayed = view.replayed;
  const textRun = useMemo(() => (replayed ? { order: replayed.order, held: replayed.held, traces: replayed.traces, step: flow.step } : null), [replayed, flow.step]);
  // A node the text's cursor picks is brought into the canvas's view when none of what it picked
  // shows, at the zoom it is at; the Statements level follows the cursor itself.
  const flowStore = useStoreApi<PrimitiveNodeType>();
  const atStatementsNow = useRef(false);
  const bringIntoView = useCallback(
    (picked: string[]) => {
      if (atStatementsNow.current) return;
      const ids = picked.filter((id) => getInternalNode(id) !== undefined);
      if (ids.length === 0) return;
      const { width, height, transform } = flowStore.getState();
      const [tx, ty, zoom] = transform;
      const seen = { left: -tx / zoom, top: -ty / zoom, right: (width - tx) / zoom, bottom: (height - ty) / zoom };
      const shows = ids.some((id) => {
        const n = getInternalNode(id)!;
        const p = n.internals.positionAbsolute;
        return p.x + (n.measured.width ?? 0) > seen.left && p.x < seen.right && p.y + (n.measured.height ?? 0) > seen.top && p.y < seen.bottom;
      });
      if (!shows) void fitView({ nodes: ids.map((id) => ({ id })), duration: 300, minZoom: zoom, maxZoom: zoom });
    },
    [flowStore, getInternalNode, fitView],
  );
  // In view mode, the text the version shown was kept as (its canvas is compiled from it).
  const viewSource = viewing !== null && viewDoc.current ? sourceOf(flowName, viewDoc.current) : null;
  const textPane = useTextPane({ flow, setFlow, nodes, edges, canvasKey, live, setNodes, setEdges, ev, idRef, viewing: viewing !== null, viewSource, tabId: activeId, onCandidate: setCandidate, run: textRun, onPick: view.pickNode, onCursorNodes: bringIntoView });
  textAhead.current = textPane.locked;
  lockSaid.current = textPane.held === "mistake" ? WORDS.heldMistake : textPane.held === "failed" ? WORDS.heldFailed : WORDS.locked;
  // The canvas's handlers, the same functions from one render to the next: a new one each render
  // went to each of its nodes, and every render of the editor drew all of them again (0.15 to
  // 0.8 s a time on a 2,000-node flow; in View runs, live, twice for each new run, 2026-11-20).
  const clicked = useRef<(e: ReactMouseEvent, n: PrimitiveNodeType) => void>(() => {});
  clicked.current = (e, n) => {
    view.onNodeClick(e, n);
    // Its code into the text's view, where the text shows.
    textPane.revealNode(n.id, true);
  };
  const onNodeClick = useCallback((e: ReactMouseEvent, n: PrimitiveNodeType) => clicked.current(e, n), []);
  const { setHoveredWire } = view;
  const onWireIn = useCallback((_: unknown, edge: Edge) => setHoveredWire(edge.id), [setHoveredWire]);
  const onWireOut = useCallback(() => setHoveredWire(null), [setHoveredWire]);

  // The canvas's level, Statements or Nodes (useCanvasLevel.ts): a row picked puts the text's
  // cursor on it (opening the text when it is shut); a row opened selects its nodes and frames
  // them at the Nodes level.
  const askTextNow = useRef(askTextOpening);
  askTextNow.current = askTextOpening;
  const showText = useCallback((ask: TextAsk) => askTextNow.current(ask), []);
  // In View runs a row picked or opened shows, in the Inspector, the last of its nodes the run ran:
  // an answer's respond.
  const inspectRow = useCallback(
    (ids: string[]) => {
      const id = viewing ? rowShows(ids, view.replayed?.order ?? []) : null;
      if (id) view.pickNode(id);
    },
    [viewing, view.replayed, view.pickNode],
  );
  const frameNodes = useCallback(
    (ids: string[]) => {
      const want = new Set(ids);
      if (ids.length > 0) setNodes((ns) => ns.map((n) => (Boolean(n.selected) === want.has(n.id) ? n : { ...n, selected: want.has(n.id) })));
      inspectRow(ids);
      // After the palette comes in beside it, and the canvas has its new width.
      setTimeout(() => void fitView(ids.length > 0 ? { nodes: ids.map((id) => ({ id })), padding: 0.3, duration: 200, maxZoom: 1.25 } : { padding: 0.1, duration: 200 }), 120);
    },
    [setNodes, fitView, inspectRow],
  );
  const canvasLevel = useCanvasLevel({
    flow,
    setFlow,
    nodes,
    edges,
    canvasKey,
    ev,
    tab: activeId,
    enabled: shown === "canvas",
    inspecting: inspectorOpen,
    showText,
    onOpened: frameNodes,
    onPicked: inspectRow,
    run: view.onCanvas,
    viewSource,
    deployed: flowName && deployedEntry ? { slug: flowName, unit: deployedEntry.unit } : null,
  });
  const atStatements = canvasLevel.level === "statements";
  atStatementsNow.current = atStatements;
  // The Grouped level draws the nodes where their statements' frames put them: a way of looking,
  // so they aren't dragged there, and the flow's own positions stay as they are.
  const grouped = canvasLevel.level === "grouped" ? canvasLevel.grouped : null;
  const drawnNodes = useMemo(
    () => {
      const placed = grouped ? decoratedNodes.map((n) => (grouped.positions.has(n.id) ? { ...n, position: grouped.positions.get(n.id)! } : n)) : decoratedNodes;
      // Only the nodes in view are drawn: each is told a size, so none is drawn just to be measured.
      return placed.map(sized);
    },
    [grouped, decoratedNodes],
  );
  // Shown grouped, the whole flow is fitted in the view; back at Nodes, it is fitted again.
  useEffect(() => {
    if (canvasLevel.level === "statements") return;
    requestAnimationFrame(() => void fitView({ padding: 0.06 }));
    // Fitted when the level changes, and once the grouping is first laid out.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [canvasLevel.level, grouped !== null]);

  // How many placed nodes are currently selected — React Flow's own selection state
  // (shift-click / drag-box), already live for delete, now also gating the "group" button
  // (P4.3.1). Cheap enough over a canvas-sized node list not to need memoizing.
  const selectedCount = nodes.filter((n) => n.selected).length;
  // "Expand" is the dual of "group": only meaningful for exactly one selected composite node —
  // mirrors group's own selectedCount<2 guard rather than a new per-node interaction
  // PrimitiveNode.tsx doesn't otherwise have for whole-node operations.
  const canExpand = selectedCount === 1 && nodes.some((n) => n.selected && n.data.body.kind === "Composite");

  // The tab strip: each open flow, what it is, and its mode.
  const tabList = tabIds.map((id) => {
    const t = id === activeId ? { meta: flow, dirty } : (stash.current.get(id) ?? blankTab(null));
    return {
      id,
      name: t.meta.name,
      kind: tabKind(t.meta, (name) => deployments.some((d) => d.slug === name)),
      dirty: t.dirty,
      mode: (t.meta.viewing ? "view" : "edit") as Mode,
    };
  });

  // The flows the editor's Home offers to open: every one saved or deployed, by name.
  const homeFlows = [...new Set([...savedFlows, ...deployments.map((d) => d.slug)])].sort().map((name) => ({
    name,
    deployed: deployments.some((d) => d.slug === name),
    saved: savedFlows.includes(name),
    open: tabList.some((t) => t.name === name),
  }));

  return (
    <NodeDocs.Provider value={describeNode}>
    <NodeActions.Provider value={nodeActions}>
    <div className="hl-main">
    {finding && <CommandPalette commands={commands} byNumber={byNumber} onColon={onColon} onClose={() => setFinding(false)} />}
    {/* The editor's tabs: its Home, then the open flows, each closing; + starts a draft. With
        no flow open (or the last one closed) the editor shows its Home. */}
    {(shown === "canvas" || shown === "editor-home") && (
      <FlowTabs
        tabs={tabList}
        active={shown === "canvas" ? activeId : -1}
        home={shown === "editor-home"}
        onHome={() => navigate({ kind: "editor-home" })}
        onSelect={switchTab}
        onClose={closeTab}
        onNew={start.onNew}
      />
    )}
    <div className={textPane.locked ? "hl-work hl-work--text-ahead" : "hl-work"} onFocusCapture={textPane.locked ? holdOff : undefined} onKeyDownCapture={textPane.locked ? holdOff : undefined}>
    {/* The palette is the flow tab's, at the Nodes level: edit mode places nodes from it; view
        mode is read only. */}
    {!viewing && shown === "canvas" && canvasLevel.level === "nodes" && (
      <Palette
        catalog={catalog}
        templates={templateNames()}
        market={{ url: market.url, error: market.error, entries: market.catalog }}
        docs={docs}
        open={paletteOpen}
        onOpen={onPaletteOpen}
      />
    )}
    <div className="hl-edit">
    {!viewing && shown === "canvas" && <MayStrip items={mayItems} deployed={deployedUnit !== undefined} sent={flowSent} />}
    {viewing && shown === "canvas" && <RunStrip slug={viewing} run={flow.selectedRun} unit={deployments.find((d) => d.slug === viewing)?.unit} />}
    <div
      className={[
        "hl-canvas",
        viewing ? "hl-canvas--viewing" : "",
        bottomShown ? "hl-canvas--bottom" : "hl-canvas--bottom-folded",
        inspectorOpen ? "" : "hl-canvas--inspector-closed",
        textPane.open ? "hl-canvas--text" : "",
        canvasShown || !textPane.open ? "" : "hl-canvas--no-canvas",
      ]
        .filter(Boolean)
        .join(" ")}
      style={textPane.open ? ({ "--text-width": `${textPane.pane.width}px` } as CSSProperties) : undefined}
      data-pane={onePane}
      onDrop={onDrop}
      onDragOver={onDragOver}
    >
      {/* The editor's bar (gaps-web.md G17): the flow, its mode, the panes, save and deploy. */}
      <div className="hl-canvas__bar">
        <FlowToolbar
          mode={viewing ? "view" : "edit"}
          canView={canView}
          onMode={onMode}
          panes={[
            { key: "c", name: "canvas", on: canvasShown || !textPane.open, toggle: toggleCanvas },
            { key: "x", name: "text", on: textPane.open, toggle: toggleText },
            // The Inspector and the bottom pane are folded and opened on themselves (› and ×, and
            // the strip each folds to), where they are; i and b still do it from anywhere.
            ...(viewing ? [{ key: "v", name: "values", on: paneShown("values"), toggle: () => showPane("values", !paneShown("values")) }] : []),
          ]}
          flowName={viewing ?? flowName}
          saved={flow.saved}
          dirty={dirty}
          entry={viewing ? deployments.find((d) => d.slug === viewing) : deployedEntry}
          navigate={navigate}
          edit={{
            onFormat: () => askTextOpening({ do: "format" }),
            onCheck: runCheck,
            onSave: () => void onSave(),
            maySave: hostCan.may("save"),
            onDeploy: () => void onDeployFlow(),
            mayDeploy: hostCan.may("deploy"),
            busy: deployBusy,
            outOfDate,
            waiting: waitingVersion,
            startsNothing,
          }}
          error={page === "canvas" ? deployError || listError : ""}
        />
        <span className="hl-onepane" role="group" aria-label="pane shown">
          {ONE_PANES.map((p) => (
            <button key={p} aria-pressed={onePane === p} onClick={() => showOnePane(p)}>
              {p}
            </button>
          ))}
        </span>
      </div>
      <div className={atStatements ? "hl-canvas__flow hl-canvas__flow--statements" : "hl-canvas__flow"}>
        <PageBoundary what="The canvas" resetKey={String(activeId)}>
        <CanvasHead
          level={canvasLevel.level}
          onLevel={canvasLevel.setLevel}
          editing={!viewing}
          histVersion={histVersion}
          canUndo={history.current.past.length > 0}
          canRedo={history.current.future.length > 0}
          onUndo={undo}
          onRedo={redo}
          onTidy={tidyCanvas}
        />
        <ReactFlow<PrimitiveNodeType>
          {...GESTURES}
          colorMode={dark ? "dark" : "light"}
          nodes={drawnNodes}
          style={laying ? LAYING : undefined}
          onNodeClick={onNodeClick}
          onEdgeMouseEnter={viewing ? onWireIn : undefined}
          onEdgeMouseLeave={viewing ? onWireOut : undefined}
          onNodesChange={onNodesLooked}
          edges={decoratedEdges}
          onEdgesChange={onEdgesLooked}
          onConnect={onConnect}
          isValidConnection={isValidConnection}
          nodeTypes={nodeTypes}
          connectionLineStyle={{ stroke: "var(--accent)", strokeWidth: 1.6 }}
          fitView={false}
          onlyRenderVisibleElements
          // The Grouped level fits a whole flow of many statements, to be zoomed into.
          minZoom={grouped ? 0.08 : 0.4}
          maxZoom={2}
          proOptions={{ hideAttribution: true }}
          // Select a node or wire, then Backspace or Delete removes it — React Flow's own built-in
          // mechanism (deleting a node also cleans up any wires attached to it; nothing hand-rolled
          // here). The default is Backspace only; Delete is added because it's the key most people
          // reach for first, especially on Windows. React Flow itself skips this handling while a
          // text input/select inside a node has focus, so editing a const's value or type is safe.
          deleteKeyCode={viewing || textPane.locked ? null : ["Backspace", "Delete"]}
          // A node dragged moves, in View runs too: there the flow shown is the deployed version's,
          // set aside on going back to Edit, so a move is for looking and is never saved. At
          // Grouped the nodes stand where their statements put them.
          nodesDraggable={!grouped && !textPane.locked}
          nodesConnectable={!viewing && !textPane.locked}
          nodesFocusable={!textPane.locked}
          edgesFocusable={!textPane.locked}
        >
          <Background variant={BackgroundVariant.Lines} gap={26} color="var(--border)" />
          <Controls showInteractive={false} onFitView={() => void fitView({ padding: 0.1 })} />
          {grouped && <StatementFrames frames={grouped.frames} />}
          {!viewing && !grouped && (
            <Panel position="bottom-right">
              <ProjectionPanel
                nodeCount={nodes.length}
                selectedCount={selectedCount}
                canExpand={canExpand}
                onProject={onProject}
                onGroup={onGroup}
                onExpand={onExpand}
                projection={projection}
                onBoundaryChange={setBoundaryValue}
                onExcludeOutput={excludeOutput}
                error={projError}
              />
            </Panel>
          )}
        </ReactFlow>
        {textPane.behind && (
          <div className="hl-behind" role="status">
            {textPane.checking ? WORDS.locked : WORDS.catchingUp}
          </div>
        )}
        {/* The work on the typed text ended without the text taken: the canvas stays locked, and
            says why (useTextPane.ts's `held`), with the pane closed too. */}
        {textPane.held && (
          <div className="hl-behind" role="status">
            {textPane.held === "mistake" ? WORDS.heldMistake : WORDS.heldFailed}
            {textPane.held === "failed" && (
              <button className="hl-text__button hl-behind__again" onClick={textPane.retry}>
                {WORDS.again}
              </button>
            )}
            {textPane.back && (
              <button className="hl-text__button hl-behind__again" onClick={textPane.back}>
                {WORDS.back}
              </button>
            )}
          </div>
        )}
        {nodes.length === 0 && !candidate && page === "canvas" && !atStatements && (
          <div className="hl-canvas__empty">drag a primitive here to place it</div>
        )}
        {/* The Statements level: over the nodes, which stay laid out beneath it (hidden), so
            opening a row frames them at once. */}
        {atStatements && (
          <div className="hl-canvas__statements">
            {canvasLevel.error && (
              <div className="hl-canvas__parse" role="status">
                The text doesn't parse: {canvasLevel.error}.{canvasLevel.graph ? " The statements are as it last did." : ""}
              </div>
            )}
            {canvasLevel.graph && canvasLevel.graph.bands.length > 0 && (
              <StatementGraph pane graph={canvasLevel.graph} against={canvasLevel.against} cursor={canvasLevel.cursorLine} onPick={canvasLevel.onPick} onOpen={canvasLevel.onOpen} run={canvasLevel.run} />
            )}
            {canvasLevel.graph && canvasLevel.graph.bands.length === 0 && (
              <div className="hl-canvas__none">
                Nothing starts a run yet: write a route, a clock or an action in the text, or place nodes at the Nodes level (l).
              </div>
            )}
          </div>
        )}
        {compositeOverlay.render(flowName ?? "untitled")}
        </PageBoundary>
      </div>
      {textPane.open &&<TextPane key={activeId} {...textPane.pane} onInspect={setWord} onCaret={canvasLevel.setCaret} />}
      <Inspector
        node={inspected && secretMarks[inspected.id] ? { ...inspected, data: { ...inspected.data, secretSinks: secretMarks[inspected.id] } } : inspected}
        unit={inspectedUnit}
        run={inspectorRun(view, flow)}
        source={inspectedSource}
        may={inspectedMay}
        open={inspectorOpen}
        onOpen={onInspectorOpen}
        word={word}
        onManual={() => navigate({ kind: "docs", page: "language/reference.md", anchor: null })}
        onSample={(name) => {
          const s = samples().find((x) => x.name === name);
          if (s) void onOpenSample(s);
        }}
        statements={
          atStatements ? (
            <InspectorText
              text={canvasLevel.paneText}
              caret={canvasLevel.caret}
              graph={canvasLevel.graph}
              picked={canvasLevel.picked}
              may={canvasLevel.may}
              fresh={freshItems}
              flow={{ name: flowName, port: settings.port, deployed: deployedEntry !== undefined }}
              onManual={() => navigate({ kind: "docs", page: "language/reference.md", anchor: null })}
              onSample={(name) => {
                const s = samples().find((x) => x.name === name);
                if (s) void onOpenSample(s);
              }}
            />
          ) : undefined
        }
      />
      {/* The bottom panes do no work while a page covers them (covered.tsx): view mode's log,
          left open under a flow's page, read the server and drew its runs again all the while. */}
      <Coverable covered={shown !== "canvas"}>
      {bottomShown && <ViewModePanes view={{ ...view, showNode: (id) => { view.showNode(id); textPane.revealNode(id); } }} flow={flow} nodes={nodes} onRestored={refreshDeployments} keys={shown === "canvas"} onClose={() => onBottomShown(false)} />}
      {/* Hidden, the bottom pane folds to a strip along the bottom, as the Inspector does along
          its side: a click opens it again. */}
      {!bottomShown && (
        <button className="hl-bottom__fold" onClick={() => onBottomShown(true)} title="open the bottom pane (b)" aria-label="open the bottom pane">
          ⌃ {viewing ? "Runs" : "Problems · Try · Replay · Settings"}
          <kbd className="hl-pane-key" aria-hidden="true">
            b
          </kbd>
        </button>
      )}
      {/* In Edit, the bottom pane's tabs (web-console-L4.md §5.4): kept while hidden, so what was
          typed into them stays. */}
      {!viewing && (
        <EditBottomPane
          shown={bottomShown}
          tab={bottom.tab}
          onTab={bottom.setTab}
          problems={bottom.problems.length}
          pending={bottom.pending}
          onClose={() => onBottomShown(false)}
          panels={{
            problems: <ProblemsTab problems={bottom.problems} pending={bottom.pending} checked={bottom.checked} failed={bottom.failed} onGo={goToProblem} />,
            try: (
              <TryRequest
                key={flowName ?? ""}
                ev={ev}
                endpoints={derived.endpoints}
                clocks={derived.clocks}
                files={derived.files}
                mails={derived.mails}
                feeds={derived.feeds}
                queues={derived.queues}
                sendsTo={sendsTo}
                websockets={derived.websockets}
                actions={derived.actions}
                errors={derived.errors}
                onAgain={facts.again ?? undefined}
                liveSlug={deployedEntry && deployedEntry.port !== null ? (flowName ?? "") : ""}
                tickSlug={deployedEntry && deployedEntry.status === "running" ? (flowName ?? "") : ""}
                mayCall={canFlow.may("request")}
                mayTick={canFlow.may("tick")}
                outOfDate={outOfDate === true}
                onViewRun={(seq) => flowName && onView(flowName, seq)}
              />
            ),
            replay: (
              <ReplayDraft
                slug={flowName}
                deployed={deployedEntry !== undefined}
                unit={derived.serverHash}
                why={derived.errors.length > 0 ? derived.errors.join("; ") : startsNothing ? "nothing would start a run" : ""}
                onAgain={facts.again ?? undefined}
                shown={editing && bottomShown && bottom.tab === "replay"}
                replay={replayDraft}
                navigate={navigate}
              />
            ),
            settings: (
              <DeploySettings
                open={editing && bottomShown && bottom.tab === "settings"}
                settings={settings}
                setSettings={editSettings}
                ask={flow.ask}
                setAsk={setAsk}
                deployment={deployedEntry}
                onApplied={refreshDeployments}
                needs={codeNeeds}
                slug={flowName}
                secretNames={secretNames}
                capabilities={flowCapabilities}
                clocks={derived.clocks.map((c) => c.label)}
                fileFolders={derived.files.map((f) => f.folder)}
              />
            ),
          }}
        />
      )}
      </Coverable>
      {/* The pages are overlays ON TOP of the always-mounted canvas — React
          Flow's own state (nodes mid-edit, viewport) lives in it and must survive navigation,
          so the canvas is covered, never unmounted. The deployments list used to live in a
          bottom-left panel on the canvas itself; it moved here wholesale — one home, not two. */}
      {shown !== "canvas" && (
        <div className="hl-pagebox">
        <PageBoundary what="This page" resetKey={format(route)}>
          {shown === "editor-home" && (
            <EditorHome
              flows={homeFlows}
              closed={closed.map((t) => ({
                name: t.meta.name,
                kind: tabKind(t.meta, (name) => deployments.some((d) => d.slug === name)),
                viewing: t.meta.viewing !== null,
                dirty: t.dirty,
              }))}
              navigate={navigate}
              onNew={start.onNew}
              onReopen={reopen}
              onKeys={start.showKeys}
            />
          )}
          {shown === "flows" && (
            <FlowsPage
              deployments={deployments}
              approvals={approvals.approvals}
              error={deployError || listError}
              openTabs={tabList}
              onOpen={onOpenFlow}
              onSwitch={switchTab}
              onNew={start.onNew}
              navigate={navigate}
              onImport={openText}
              exportOf={async (name) => printHolon(name, (await getFlow(name)).document, ev)}
              manifestOf={manifestOfDocument}
            />
          )}
          {shown === "approvals" && route.kind === "approvals" && (
            <ApprovalsPage
              tab={route.tab}
              approvals={approvals.approvals}
              deployments={deployments}
              runs={approvals.runs}
              access={approvals.access}
              unread={approvals.unread}
              me={me}
              navigate={navigate}
              textOf={(slug, doc) => documentText(slug, doc)}
              onDeclined={approvals.refresh}
              onDecided={() => {
                approvals.refresh();
                refreshDeployments();
              }}
            />
          )}
          {shown === "approvals" && route.kind === "review" && (
            <ReviewPage
              key={route.slug}
              slug={route.slug}
              version={route.version}
              queue={approvals.queue}
              deployments={deployments}
              navigate={navigate}
              prepare={prepareSaved}
              textOf={(slug, doc) => documentText(slug, doc)}
              onKeep={approvals.keep}
              onDeclined={approvals.refresh}
              onDeployed={(slug, version) => {
                refreshDeployments();
                approvals.refresh();
                toast(`Deployed ${slug} v${version}.`, "ok");
                navigate({ kind: "flow", slug, tab: "status" });
              }}
            />
          )}
          {shown === "library" && route.kind === "library" && (
            <LibraryPage
              tab={route.tab}
              navigate={navigate}
              samples={samples()}
              itemsOf={(sample) => manifestOfDocument(buildSample(sample, ev)).items}
              onOpenSample={onOpenSample}
              textOfSample={(sample) => sample.text}
              marketplace={{
                url: market.url,
                onChange: market.refresh,
                listings: market.listings,
                adoption: (root, name) => new Set(market.listings.filter((l) => l.name !== name && l.contains.includes(root)).map((l) => l.name)).size,
                onYank: market.yank,
              }}
            />
          )}
          {/* The host's pages, to whoever may view them (HostPages.tsx, PeoplePages.tsx); to anyone else, why not. */}
          {pages.can.known &&
            ((shown === "resources" && !pages.resources) || (shown === "people" && pages.people === null) || (shown === "policy" && !pages.policy)) && (
              <p className="hl-flow__note">{notShown(pages.can.may(shown === "resources" ? "resources" : shown === "people" ? "people" : "policy"))}</p>
            )}
          {/* Someone who may not see everyone: the agents and services they own. */}
          {shown === "people" && pages.people === "owned" && <OwnedPage />}
          {shown === "resources" && route.kind === "resources" && pages.resources && (
            <ResourcesPage tab={route.tab} deployments={deployments} onOpenDeployment={(slug) => navigate({ kind: "flow", slug, tab: "settings" })} />
          )}
          {/* Its tabs, and each principal's, group's and access version's page (PeoplePages.tsx). */}
          {shown === "people" && pages.people === "everyone" && <PeoplePage me={me.name} route={route} />}
          {shown === "policy" && pages.policy && <PolicyPage deployments={deployments} onOpenDeployment={(slug) => navigate({ kind: "flow", slug, tab: "status" })} />}
          {shown === "docs" && (
            <Suspense fallback={<div style={{ color: "var(--faint)" }}>loading the manual…</div>}>
              <ManualPage at={manualAt} onGo={setManualAt} onTry={openText} />
            </Suspense>
          )}
          {shown === "welcome" && (
            <WelcomePage
              name={me.name}
              showOnStart={start.prefs.welcome !== false}
              onShowOnStart={(show) => start.onPrefs({ ...start.prefs, welcome: show })}
              onAction={(a) => (a === "new" ? start.onNew() : setPage(a === "samples" ? "library" : a))}
              onManual={() => setPage("docs")}
              done={{ saved: savedFlows.length > 0, deployed: deployments.length > 0, ran: deployments.some((d) => d.trigger_count > 0) }}
              notes={start.prefs.notes ?? ""}
              onNotes={(notes) => start.onPrefs({ ...start.prefs, notes })}
            />
          )}
          {shown === "home" && <OverviewPage name={me.name} admin={pages.host} deployments={deployments} approvals={approvals.approvals} runs={approvals.runs} unread={approvals.unread} navigate={navigate} onNew={start.onNew} />}
          {shown === "flow" && (route.kind === "flow" || route.kind === "run") && (
            <FlowPage
              slug={route.slug}
              tab={route.kind === "flow" ? route.tab : "runs"}
              run={route.kind === "run" ? route.seq : null}
              entry={deployments.find((d) => d.slug === route.slug)}
              waiting={approvals.approvals.filter((a) => a.slug === route.slug)}
              navigate={navigate}
              codeText={async (unit) => {
                // The text the version was deployed from, as kept: two versions compare as they read.
                const { text } = await getDeployedText(route.slug, unit);
                return text;
              }}
              onRestored={refreshDeployments}
              manifestOf={manifestOfDocument}
              card={{
                onAction: (action, from) => changeDeployment(route.slug, action, from).then(() => refreshDeployments()),
                onChanged: refreshDeployments,
                onRemove: async (forget) => {
                  const { records } = await deleteDeployment(route.slug);
                  if (!forget) {
                    // In full to whoever views the host; within the data folder to anyone else.
                    const within = records && !/^([A-Za-z]:[\\/]|[\\/])/.test(records) ? " in the server's data folder" : "";
                    toast(`Removed ${route.slug}.${records ? ` Its run records are kept in ${records}${within}.` : ""}`, "ok");
                  } else {
                    // Its keys forgotten once it is gone (keys.rs): what it left can't be opened again.
                    const f: Forgotten = await forgetKeys(route.slug).catch((e: unknown): Forgotten => ({ slug: route.slug, forgotten: false, root: { rotated: false }, error: e instanceof Error ? e.message : String(e) }));
                    if (f.error) toast(`Removed ${route.slug}, but its keys aren't forgotten: ${f.error}`, "bad");
                    else if (!f.root.rotated && f.forgotten) toast(`Removed ${route.slug} and forgot its keys. The root key isn't rotated: ${f.root.why ?? ""}`, "bad");
                    else
                      toast(
                        `Removed ${route.slug} and forgot its keys: its log, records and backups open nowhere again; its code stays in the content store. The root key changed: back up the new one (holon key export --to file:PATH); backups and copies of the data folder taken before open only with the old.${f.root.pending ? ` ${f.root.pending}` : ""}`,
                        "ok",
                      );
                  }
                  refreshDeployments();
                  navigate({ kind: "flows" });
                },
                focus: focus?.slug === route.slug ? focus.n : undefined,
              }}
            />
          )}
        </PageBoundary>
        </div>
      )}
    </div>
    </div>
    </div>
    </div>
    </NodeActions.Provider>
    </NodeDocs.Provider>
  );
}

function Editor({ me }: { me: Me }) {
  // What the work area shows: a page, or the canvas (the active flow's tab), as the address
  // says (routes.ts). A place shown by another page's is written as that page's.
  const { route, navigate, arrivedAt, fromReplace } = useHashRoute();
  const page = pageOf(route);
  const setPage = useCallback((p: AppPage) => navigate(routeOfPage(p)), [navigate]);
  const toast = useToast();
  const [waiting, setWaiting] = useState<Waiting>({ changes: 0, runs: 0 });
  // The host's pages this person is shown, as `can` answers (the nav, the palette, the pages).
  const pages = useHostPages(me);
  const routeKey = format(route);
  useEffect(() => {
    const as = shownAt(route);
    if (as === null) return;
    if (route.kind === "notfound") toast(nothingAt(route.hash), "bad");
    navigate(as, { replace: true });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [routeKey]);
  const routeNow = useRef(route);
  routeNow.current = route;

  // The keys that work anywhere (keymap.ts): a page by its number, Esc up, F6 across the panes,
  // and ? for them all. In the editor Esc stays the canvas's (and its overlays'): a run viewed
  // there is followed live, so going up from it would only be taken back.
  const [keysShown, setKeysShown] = useState(false);
  const toPage = (i: number) => () => {
    const to: Route[] = [
      { kind: "overview" },
      { kind: "approvals", tab: "deploys" },
      { kind: "flows" },
      { kind: "editor", slug: null, view: false, seq: null },
      { kind: "library", tab: "samples" },
      { kind: "resources", tab: "databases" },
      { kind: "people", tab: "people" },
      { kind: "policy" },
    ];
    navigate(to[i]);
  };
  useKeys("anywhere", {
    "1": toPage(0),
    "2": toPage(1),
    "3": toPage(2),
    "4": toPage(3),
    "5": toPage(4),
    "6": toPage(5),
    "7": toPage(6),
    "8": toPage(7),
    s: () => navigate({ kind: "start" }),
    d: () => navigate({ kind: "docs", page: null, anchor: null }),
    "?": () => setKeysShown(true),
    Escape: () => {
      if (route.kind === "editor") return false;
      const up = parentOf(route);
      if (!up) return false;
      navigate(up);
    },
    F6: () => movePane(1),
    "shift+F6": () => movePane(-1),
    t: () => onUi(ui === "terminal" ? "clean" : "terminal"),
  });
  // The command palette (ui/CommandPalette.tsx, its entries the canvas's): Ctrl+K, /, or the top bar.
  const [finding, setFinding] = useState(false);
  useKeys("anywhere", { "ctrl+k": () => setFinding(true), "/": () => setFinding(true) }, { whileTyping: ["ctrl+k"] });
  // What the editor keeps for this person (home.ts): read once, saved as it changes. The welcome
  // opens on start unless they said not to; otherwise the editor starts at home.
  const [prefs, setPrefsState] = useState<Prefs>({});
  useEffect(() => {
    getPrefs()
      .then((raw) => {
        const p = readPrefs(raw);
        setPrefsState(p);
        // The account's look wins over this browser's.
        if (p.theme) applyTheme(p.theme);
        if (p.ui) applyUi(p.ui);
        if (p.welcome !== false) {
          // Shown only if they are still where the editor started, at no address of their
          // own: prefs that arrive after they opened something else don't take them away from
          // it, and a place they asked for is kept.
          if (arrivedAt === "" && routeNow.current.kind === "overview") navigate({ kind: "start" }, { replace: true });
        }
      })
      .catch(() => undefined);
  }, []);
  const onPrefs = useCallback((p: Prefs) => {
    setPrefsState(p);
    if (p.theme) applyTheme(p.theme);
    if (p.ui) applyUi(p.ui);
    setPrefs(p).catch(() => undefined);
  }, []);
  // The interface (look.ts): Clean, or Terminal; `t` switches, and says how to switch back.
  const ui = prefs.ui ?? storedUi();
  const onUi = (u: Ui) => {
    onPrefs({ ...prefs, ui: u });
    toast(u === "terminal" ? "Terminal interface: mono, square, keys on show. t to switch back." : "Clean interface. t for Terminal.");
  };
  const [catalog, setCatalog] = useState<WUnit[] | null>(null);
  // What each primitive does, from core: on each node, the palette and the component tab.
  const [docs, setDocs] = useState<Map<string, string>>(new Map());
  const [variadic, setVariadic] = useState<Set<string>>(new Set());
  const [error, setError] = useState<string>("");
  // "New" asks the canvas for an untitled draft in a tab of its own; `nonce` makes each New take effect.
  const [pendingNew, setPendingNew] = useState<{ nonce: number } | null>(null);

  useEffect(() => {
    (async () => {
      await ensureReady();
      setDocs(primitiveDocs());
      setCatalog(primitiveCatalog());
      setVariadic(variadicPrimitives());
    })().catch((e: unknown) => setError(String(e)));
  }, []);

  // The canvas is shown by the new tab itself (useTabs's showTab), with it: shown first, the
  // address would name the tab before it, and be put back there.
  const onNew = () => setPendingNew((p) => ({ nonce: (p?.nonce ?? 0) + 1 }));

  return (
    <Shell
      route={route}
      page={page}
      navigate={navigate}
      me={me}
      pages={pages}
      onNew={onNew}
      onFind={() => setFinding(true)}
      onStart={() => setPage("welcome")}
      onKeys={() => setKeysShown(true)}
      theme={prefs.theme ?? storedTheme()}
      onTheme={(theme) => onPrefs({ ...prefs, theme })}
      ui={ui}
      onUi={onUi}
      waiting={waiting}
    >
      {keysShown && <KeysDialog onClose={() => setKeysShown(false)} />}
      {error ? (
        <pre className="hl-error">{error}</pre>
      ) : (
        // Busy while the core (the wasm) loads: every page here waits for it, and on a slow
        // machine that is long. The e2e harness waits for this to end after a page loads
        // (fixtures.ts's `settled`).
        <div className="hl-body" aria-busy={catalog === null}>
          {catalog === null && <div style={{ padding: 24, color: "var(--faint)" }}>loading the editor…</div>}
          <ReactFlowProvider>
            {catalog && (
              <Canvas
                catalog={catalog}
                variadic={variadic}
                page={page}
                setPage={setPage}
                route={route}
                routeFromReplace={fromReplace}
                navigate={navigate}
                pendingNew={pendingNew}
                docs={docs}
                me={me}
                pages={pages}
                start={{ prefs, onPrefs, onNew, showKeys: () => setKeysShown(true), finding, onFinding: setFinding, onWaiting: setWaiting }}
              />
            )}
          </ReactFlowProvider>
        </div>
      )}
    </Shell>
  );
}

/** The panes a phone shows one at a time, as the switcher in the editor's bar picks. */
const ONE_PANES = ["canvas", "text", "inspector", "bottom"] as const;
type OnePane = (typeof ONE_PANES)[number];

/** Whether the editor is as narrow as a phone (styles.css's 560 px). */
const phone = () => typeof window.matchMedia === "function" && window.matchMedia("(max-width: 560px)").matches;

/** The panes F6 moves between, in the page's order: the side nav, the top bar, the canvas, its
 *  side panes and the labelled regions of the page shown. */
const PANES = '.hl-nav, .hl-top, .hl-canvas__flow, [role="complementary"], [role="region"][aria-label]:not(.hl-toasts), main';

function movePane(by: -1 | 1) {
  const panes = [...document.querySelectorAll<HTMLElement>(PANES)].filter((p) => p.offsetParent !== null || p.getClientRects().length > 0);
  if (panes.length === 0) return;
  const at = panes.findIndex((p) => p.contains(document.activeElement));
  const next = panes[at < 0 ? (by > 0 ? 0 : panes.length - 1) : (at + by + panes.length) % panes.length];
  if (!next.hasAttribute("tabindex") && next.tabIndex < 0) next.tabIndex = -1;
  next.focus();
}

/** A canvas of more nodes than this has what it declares worked out off the page's thread. */
const BIG_CANVAS = 2000;
/** What a canvas declares, as the worker gives it (compileWorker.ts `facts`). */
type CanvasFacts = { derived: DerivedServer; caps: string[] | null; sent: Record<string, string[]> | undefined; marks: Record<string, string[]>; /** The units made for them, for the page to put in (carriedUnits.ts). */ built?: CarriedUnits; /** Why they could not be worked out. */ failed?: unknown };
const NOTHING_DERIVED: DerivedServer = { endpoints: [], clocks: [], files: [], mails: [], feeds: [], queues: [], websockets: [], actions: [], errors: [], serverHash: null, trace: {} };
const NO_MARKS: Record<string, string[]> = {};

/** A canvas being laid out is not shown where the compiler put it (boxes over one another). */
const LAYING = { opacity: 0 };

export default function App() {
  return (
    <DialogProvider>
      <ToastProvider>
        <AuthGate>{(me) => <Editor me={me} />}</AuthGate>
      </ToastProvider>
      <Compiling />
    </DialogProvider>
  );
}