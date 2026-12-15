// Deploying the open flow: one action for the whole flow, named after it (the editor's bar,
// beside save). It deploys as the server its handlers derive (routes, clocks, file handlers, actions);
// a flow with none starts nothing, and doesn't deploy. Before anything is sent, the person sees
// exactly what it may touch (the server's consent gate checks the same list), in the dialog.
// Running, pausing or stopping it once deployed is its page's (FlowPage.tsx). Whoever the server
// wouldn't let deploy it is told why before anything is staged; whoever may deploy it but not
// approve what it asks proposes it, for someone who may (can.ts), and is told it waits in
// Approvals. One whose runs would wait at an approval no one here can decide yet is asked again,
// naming it (touches.ts askAgain).

import { createElement, useCallback, useEffect, useMemo, useState, type MutableRefObject } from "react";
import type { Edge, Viewport } from "@xyflow/react";
import type { DerivedServer } from "./canvasOps";
import { documentUnits } from "./docUnits";
import { bindingsOfLater, printLater } from "./holonText";
import { isWEncapError } from "./diagnostics";
import { describeItemSending, type Evaluator } from "./holon";
import { stageHeld } from "./canvasUnits";
import { deployUnit, getDeployedText, listProposals, previewDeploy, type DeploymentEntry, type DeploymentSettings, type FlowDocument } from "./server";
import { flowToKeepLater, type KeptFlow } from "./keptFlow";
import type { FlowSettings } from "./DeploySettings";
import { deploymentSettings, deploySends, settingsChanges, textBeside, textSettings } from "./deploymentSettings";
import { canOn } from "./can";
import { useToast } from "./ui/Toast";
import { askAgain, touchLines } from "./touches";
import type { useDialog } from "./Dialog";
import { codeHunk, touchHunks, type Hunk } from "./hunks";
import { Review } from "./Review";
import { ReplayRuns } from "./ReplayRuns";
import type { PrimitiveNodeType } from "./PrimitiveNode";
import { saidAsText } from "./SecretSaid";

type Dialogs = Pick<ReturnType<typeof useDialog>, "confirm" | "prompt">;

export function useDeployFlow({
  flowName,
  setFlowName,
  nodes,
  live,
  derived,
  settled,
  flowCapabilities,
  settings,
  ask: asked,
  onAskSent,
  source,
  getViewport,
  ev,
  dialog,
  deployments,
  refreshDeployments,
  setError,
  onDeployed,
  onProposedSave,
}: {
  flowName: string | null;
  setFlowName: (name: string) => void;
  nodes: PrimitiveNodeType[];
  live: MutableRefObject<{ nodes: PrimitiveNodeType[]; edges: Edge[] }>;
  /** The server the canvas declares (canvasOps.deriveServer). */
  derived: DerivedServer;
  /** The same as of now, once a large canvas's facts that got no answer in time are asked again
   *  and answered (App.tsx): a deploy pressed again does what its error says. */
  settled?: () => Promise<DerivedServer>;
  /** What the flow would ask for, by consent name. */
  flowCapabilities: string[];
  settings: FlowSettings;
  /** Its deployment's settings as changed in the Settings pane, not yet on it (tabs.ts
   *  `FlowMeta.ask`): a first deploy sends them (or, untouched, what the text says); a redeploy
   *  sends them only when changed, and otherwise none, the deployment keeping its own. */
  ask: DeploymentSettings | null;
  /** The deploy carried `ask`: it is the deployment's now. */
  onAskSent?: () => void;
  /** The flow's text as typed, when it stands for the canvas (tabs.ts `sourceToSave`); null when
   *  the text is only the canvas printed. */
  source: string | null;
  getViewport: () => Viewport;
  ev: Evaluator;
  dialog: Dialogs;
  deployments: DeploymentEntry[];
  refreshDeployments: () => void;
  setError: (msg: string) => void;
  onDeployed?: (name: string) => void;
  /** A proposal saves the flow as its author's (proposals.rs): the stamp of that save, which the
   *  tab's next save replaces (tabs.ts `FlowMeta.savedAt`). */
  onProposedSave?: (savedAt: number) => void;
}) {
  const [deployBusy, setDeployBusy] = useState(false);
  const toast = useToast();
  const deployedEntry = flowName ? deployments.find((d) => d.slug === flowName) : undefined;
  const outOfDate = deployedEntry && derived.serverHash ? deployedEntry.unit !== derived.serverHash : null;
  // The version the flow as it is now waits as, when it is proposed already (a proposal of the same
  // unit, waiting for a person): not a change to deploy, but one to approve. Read again after a deploy.
  const waitKey = outOfDate && flowName && derived.serverHash ? `${flowName} ${derived.serverHash}` : null;
  const [waits, setWaits] = useState<{ key: string; version: number | null } | null>(null);
  useEffect(() => {
    if (!waitKey || deployBusy) return;
    const [slug, unit] = waitKey.split(" ");
    let live = true;
    listProposals().then(
      (ps) => live && setWaits({ key: waitKey, version: ps.find((p) => p.state === "waiting" && p.slug === slug && p.unit === unit)?.version ?? null }),
      () => {},
    );
    return () => {
      live = false;
    };
  }, [waitKey, deployBusy]);
  const waitingVersion = waits && waits.key === waitKey ? waits.version : null;

  // The secrets the flow reads, by name: what Settings lets you set. From its derived manifest, so a
  // secret inside a placed holon counts; plus its own `secret` nodes, for while it doesn't derive.
  const secretNames = useMemo(
    () =>
      [
        ...new Set([
          ...flowCapabilities.flatMap((c) => {
            const m = /^SecretRead\("(.*)"\)$/.exec(c);
            return m ? [m[1]] : [];
          }),
          ...nodes.flatMap((n) =>
            n.data.name === "secret" && n.data.body.kind === "Primitive"
              ? n.data.params.flatMap((p) => (p.name === "name" && p.kind === "Frozen" ? [p.value] : []))
              : [],
          ),
        ]),
      ].sort(),
    [nodes, flowCapabilities],
  );

  const onDeployFlow = useCallback(async () => {
    setError("");
    let name = flowName;
    if (!name) {
      name = await dialog.prompt("Name this flow first (letters, digits, - and _ only). Its deployment takes the name:");
      if (!name) return;
      // A draft named now (New opens untitled) mustn't quietly replace what runs under that name.
      if (deployments.some((d) => d.slug === name) && !(await dialog.confirm(`"${name}" is deployed already. Update it with this flow?`, "Update"))) return;
      setFlowName(name);
    }
    // What the server would answer on this flow, named just now or not.
    const can = await canOn(name);
    const refused = can.may("deploy");
    if (refused !== true) {
      setError(refused);
      return;
    }
    let hash: string;
    const now = settled ? await settled() : derived;
    const trace = now.trace;
    // What is sent: its text (as typed, or the canvas printed), which the server compiles, and where
    // its nodes were moved. A canvas its text doesn't spell can't be deployed (keptFlow.ts).
    let kept: KeptFlow & { document: FlowDocument };
    try {
      if (now.errors.length > 0) throw new Error(now.errors.join("; "));
      if (now.endpoints.length + now.clocks.length + now.files.length + now.mails.length + now.feeds.length + now.queues.length + now.websockets.length + now.actions.length === 0) {
        throw new Error(live.current.nodes.length === 0 ? "nothing to deploy: the canvas is empty" : "nothing would start a run: add a route, a websocket, a clock, a file, mail, feed or queue handler or an action");
      }
      if (!now.serverHash) throw new Error(`"${settings.port}" is not a port (set it in Settings, in the bottom pane)`);
      hash = now.serverHash;
      const { nodes: ns, edges: es } = live.current;
      const carried = documentUnits(ns.flatMap((n) => (n.data.body.kind === "Composite" ? [n.data.body.hash] : [])), ev);
      // The text's names ride with it, as they do with a save: a run then explains as the text reads.
      const bindings = source !== null ? await bindingsOfLater(source, { nodes: ns, edges: es }, ev, { flow: name }) : null;
      const document: FlowDocument = {
        nodes: ns,
        edges: es,
        viewport: getViewport(),
        ...carried,
        server: settings,
        trace,
        ...(source !== null ? { source } : {}),
        ...(bindings ? { bindings } : {}),
      };
      // Off the page's thread (compiler.ts): both read the whole flow.
      const text = source ?? (await printLater(name, document, ev, { flow: name, by: "deploy" }).promise);
      kept = { ...(await flowToKeepLater(document, text, hash, { flow: name })), document };
    } catch (err) {
      setError(isWEncapError(err) ? err.message : err instanceof Error ? err.message : String(err));
      return;
    }
    // The host decides what needs approval (its policy, and what this deployment was already
    // granted): ask it, then show asked against granted, and acknowledge exactly what it asks;
    // proposed, nothing (the server refuses an acknowledgement from someone who doesn't approve).
    const entry = deployments.find((d) => d.slug === name);
    const existing = entry !== undefined;
    // What it sends of its deployment's settings: a first deploy's, or a change made in the
    // Settings pane; else none, and the deployment keeps its own (docs/L4s/one-deploy-plan.md).
    const { sending, under } = deploySends(entry, asked, textSettings(settings));
    let ask: string[];
    let proposes = false;
    try {
      // A large canvas's facts are worked out off the page (App.tsx), so the page's workspace
      // doesn't hold the flow's unit yet: the units that came with the facts are put in.
      await stageHeld(ev, hash);
      const preview = await previewDeploy(name, hash, sending?.requirements, sending?.browsers);
      if (preview.refused) {
        setError(`this host can't grant that: ${preview.refused}`);
        return;
      }
      ask = preview.needs_approval;
      // Each item says whether the flow can run without it (deploy settings' optional ones).
      const optional = under.requirements?.optional ?? [];
      const said = (i: string) => `• ${saidAsText(i, describeItemSending(i, preview.sent))}${optional.includes(i) ? " (optional: it runs without it)" : ""}`;
      // Someone who may not approve what it asks proposes it: it waits in Approvals.
      const notApproving = can.may("approve");
      proposes = ask.length > 0 && notApproving !== true;
      const lines = [proposes ? `Propose "${name}"?` : `${existing ? "Update" : "Deploy"} "${name}"?`];
      if (ask.length > 0) lines.push("", proposes ? "It needs a person's approval to:" : "It needs your approval to:", ...ask.map(said));
      if (proposes) lines.push("", `You may not approve it (${notApproving}): it waits in Approvals for someone who may.`);
      // An agent's deploy leaves its secrets out: a person grants them back.
      if (preview.withheld?.length) lines.push("", `Left out, for a person to grant back: ${preview.withheld.join(", ")}`);
      // The review (Review.tsx): its text beside the version deployed, then everything it touches
      // beside what it touches now, and whether this server is ready for each (a secret not set
      // yet, a folder not bound).
      const hunks: Hunk[] = [];
      const code = await codeNow(kept.text, name, existing);
      if (code) hunks.push(code);
      const touches = touchHunks(touchLines(preview.touches, preview.settings));
      hunks.push(...touches);
      if (touches.length === 0 && preview.already_granted.length > 0) lines.push("", "Already granted:", ...preview.already_granted.map(said));
      if (touches.length === 0 && preview.missing_secrets.length > 0) {
        lines.push("", `Not set yet: ${preview.missing_secrets.join(", ")} (set them in Settings → secrets, in the bottom pane; until then those nodes stay empty)`);
      }
      const pages = under.browsers ?? [];
      if (pages.length > 0) lines.push("", `Web pages from ${pages.includes("*") ? "any site" : pages.join(", ")} may call its routes.`);
      if (entry && sending) {
        const changes = settingsChanges(deploymentSettings(entry), sending);
        if (changes.length > 0) lines.push("", "Its settings change, as set in Settings:", ...changes.map((l) => `• ${l}`));
      } else if (entry) {
        // A deploy keeps the deployment's settings: where the text says otherwise, it says so.
        const beside = textBeside(textSettings(settings), deploymentSettings(entry));
        if (beside.length > 0) lines.push("", "Its settings stay as its deployment has them (change them in Settings, in the bottom pane):", ...beside.map((l) => `• ${l}`));
      }
      if (existing) lines.push("", "Its state and sessions are kept.");
      const action = proposes ? "Propose" : ask.length > 0 ? "Approve and deploy" : existing ? "Update" : "Deploy";
      // A deployed flow's new version, replayed on its recent runs first (G11).
      const review = hunks.length > 0 ? createElement(Review, { hunks }) : null;
      const shown = existing ? createElement("div", { style: { display: "grid", gap: 10 } }, createElement(ReplayRuns, { slug: name, unit: hash }), review) : review;
      if (!(await dialog.confirm(lines.join("\n"), action, shown ?? undefined))) return;
      const again = askAgain(name, preview.touches, action);
      if (again && !(await dialog.confirm(again, `${action} anyway`))) return;
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
      return;
    }
    setDeployBusy(true);
    try {
      const done = await deployUnit(name, hash, proposes ? [] : ask, kept, sending);
      if (sending) onAskSent?.();
      refreshDeployments();
      // Proposed (as the dialog said, or as the server decided): nothing deployed yet.
      if (done.proposal) {
        if (done.proposal.saved_at !== undefined) onProposedSave?.(done.proposal.saved_at);
        toast(`Proposed version ${done.proposal.version ?? "?"} of "${name}": it waits in Approvals for someone who may approve it.`, "info");
      } else onDeployed?.(name);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setDeployBusy(false);
    }
  }, [flowName, setFlowName, dialog, derived, settled, settings, asked, onAskSent, source, live, ev, deployments, refreshDeployments, getViewport, setError, onDeployed, onProposedSave, toast]);

  /** The code's hunk: the text it sends beside the deployed version's (none on a first deploy, or
   *  when that version keeps none). */
  async function codeNow(now: string, name: string, existing: boolean): Promise<Hunk | null> {
    if (!existing) return codeHunk(null, now);
    const deployed = await getDeployedText(name).then(
      (k) => k.text,
      () => null,
    );
    return codeHunk(deployed, now);
  }

  return { deployedEntry, outOfDate, waitingVersion, deployBusy, secretNames, onDeployFlow };
}
