// A deployment's settings, as the editor reads and changes them (docs/L4s/one-deploy-plan.md): a
// flow is a class, a deployment its instance. What the flow's text says (its limits, how long it
// keeps runs, the pages it answers, what it can run without) is what a first deploy starts from;
// from then on they are the deployment's own, kept by every deploy that doesn't change them, and
// changed as a deploy of the version it runs would ask them (`POST …/settings`). What its code
// needs (plain HTTP to a host written `http://`, private addresses) is inferred, never set here.

import { canOn } from "./can";
import type { useDialog } from "./Dialog";
import { agentsChanged, asksGrouped, describeItem, describeItemSending, settingsHold } from "./holon";
import { saidAsText } from "./SecretSaid";
import { askSettings, previewDeploy, type DeploymentEntry, type DeploymentSettings, type Difference, type Requirements } from "./server";

/** The limits a deployment can be given, with what a person reads for each (permissions.rs's
 *  names). */
export const LIMITS: [string, string][] = [
  ["request_timeout_ms", "request timeout (ms)"],
  ["connect_timeout_ms", "connect timeout (ms)"],
  ["run_budget_ms", "run budget, request (ms)"],
  ["clock_run_budget_ms", "run budget, clock (ms)"],
  ["max_requests", "requests per run"],
  ["per_host_concurrency", "concurrent per host"],
  ["max_request_bytes", "request size (bytes)"],
  ["max_response_bytes", "response size (bytes)"],
  ["max_header_bytes", "header size (bytes)"],
  ["max_redirects", "redirects"],
  ["max_steps", "steps between outbound calls"],
  ["max_fuel", "js instructions between outbound calls"],
  ["max_memory", "memory held between outbound calls (bytes)"],
  ["max_await_seconds", "longest wait (s)"],
  ["max_waiting_runs", "runs waiting at once"],
  ["max_waiting_bytes", "waiting runs, in all (bytes)"],
  ["max_concurrent_runs", "runs answered at once"],
  ["max_call_depth", "flows calling flows, deep"],
  ["inline_file_bytes", "file read whole (bytes)"],
  ["max_file_read_bytes", "file reads per run (bytes)"],
  ["max_file_write_bytes", "file writes per run (bytes)"],
  ["max_files_per_run", "files per run"],
  ["max_served_bytes", "file a route answers with (bytes)"],
  ["max_pack_bytes", "pack size (bytes)"],
  ["max_packs_per_run", "packs per run"],
  ["channel_keep", "packs a channel keeps"],
  ["channel_buffer", "packs a subscriber may fall behind"],
  ["max_subscribers", "subscribers per channel"],
  ["max_websockets", "WebSocket connections open"],
  ["max_message_bytes", "WebSocket message size (bytes)"],
  ["messages_per_second", "WebSocket messages a second, each"],
  ["keep_runs", "runs the log keeps"],
  ["keep_run_days", "days the log keeps runs"],
];

const labelOf = (name: string) => LIMITS.find(([n]) => n === name)?.[1] ?? name;

/** A flow's `browsers` line, as the list a deployment answers. */
const pagesOf = (browsers?: string) => (browsers ?? "").split(/[\s,]+/).filter(Boolean);

/** What a flow's text says of a deployment's settings: its limits (its `keep` among them), what it
 *  can run without (an import's `optional`), and the pages it answers. A first deploy starts
 *  from them; a deployment's own are its from then on. */
export function textSettings(server: { requirements?: Requirements; browsers?: string } | undefined): DeploymentSettings {
  const limits = server?.requirements?.limits;
  const optional = server?.requirements?.optional;
  return {
    requirements: {
      ...(limits && Object.keys(limits).length > 0 ? { limits } : {}),
      ...(optional && optional.length > 0 ? { optional: [...optional].sort() } : {}),
    },
    browsers: pagesOf(server?.browsers),
  };
}

/** The actions of the version a deployment runs (`action reset`'s `reset`), from its triggers:
 *  what "all" is, and what the agents lines are said against. */
export const actionsOf = (entry: { triggers?: string[] } | undefined): string[] => (entry?.triggers ?? []).flatMap((t) => (t.startsWith("action ") ? [t.slice("action ".length)] : []));

/** A deployment's settings, as its entry says them. */
export const deploymentSettings = (entry: DeploymentEntry): DeploymentSettings => ({
  requirements: entry.requirements ?? {},
  browsers: entry.browsers ?? [],
  ...(entry.port != null ? { port: entry.port } : {}),
});

/** What a deploy sends of its deployment's settings, and what it runs under: a first deploy
 *  sends what the Settings pane set (`ask`) or, untouched, what its text says; a redeploy sends a
 *  change made there, and otherwise none, the deployment keeping its own. The one rule the
 *  editor's deploy and its review go by. */
export function deploySends(entry: DeploymentEntry | undefined, ask: DeploymentSettings | null, text: DeploymentSettings): { sending?: DeploymentSettings; under: DeploymentSettings } {
  const sending = entry ? (ask ?? undefined) : (ask ?? text);
  return { sending, under: sending ?? (entry ? deploymentSettings(entry) : text) };
}

/** The two as one canonical string: equal when they set the same. */
export function settingsKey(s: DeploymentSettings): string {
  const r = s.requirements ?? {};
  const sorted = (xs?: string[]) => [...(xs ?? [])].sort();
  const limits = Object.fromEntries(Object.entries(r.limits ?? {}).sort(([a], [b]) => a.localeCompare(b)));
  return JSON.stringify([limits, sorted(r.plain_http), r.private_addresses === true, sorted(r.optional), sorted(r.agents), r.agent_logs === true, sorted(s.browsers), s.port ?? null]);
}

/** What setting `now` over `was` changes, a line each, as a person reads it; which of its
 *  `actions` agents may run said as every place says it. */
export function settingsChanges(was: DeploymentSettings, now: DeploymentSettings, actions: string[] = []): string[] {
  const a = was.requirements ?? {};
  const b = now.requirements ?? {};
  const lines: string[] = [];
  const names = [...new Set([...Object.keys(a.limits ?? {}), ...Object.keys(b.limits ?? {})])].sort();
  for (const name of names) {
    const [x, y] = [a.limits?.[name], b.limits?.[name]];
    if (x !== y) lines.push(`${labelOf(name)}: ${x ?? "the host's default"} → ${y ?? "the host's default"}`);
  }
  const diff = (xs: string[] | undefined, ys: string[] | undefined, on: (x: string) => string, off: (x: string) => string) => {
    for (const x of ys ?? []) if (!(xs ?? []).includes(x)) lines.push(on(x));
    for (const x of xs ?? []) if (!(ys ?? []).includes(x)) lines.push(off(x));
  };
  diff(a.optional, b.optional, (x) => `${saidAsText(x, describeItem(x))}: optional, it runs without it`, (x) => `${saidAsText(x, describeItem(x))}: required again`);
  lines.push(...agentsChanged(a.agents ?? [], b.agents ?? [], actions));
  if ((a.agent_logs === true) !== (b.agent_logs === true)) lines.push(b.agent_logs ? "agents may read its log lines" : "agents may no longer read its log lines");
  diff(a.plain_http, b.plain_http, (x) => `plain HTTP to ${x}`, (x) => `no plain HTTP to ${x}, but where its code says http://`);
  if ((a.private_addresses === true) !== (b.private_addresses === true)) lines.push(b.private_addresses ? "private addresses" : "no private addresses, but where its code writes one");
  diff(was.browsers, now.browsers, (x) => `web pages from ${x === "*" ? "any site" : x}`, (x) => `no web pages from ${x === "*" ? "any site" : x}`);
  if (now.port !== undefined && now.port !== was.port) lines.push(`port: ${was.port ?? "none"} → ${now.port}`);
  return lines;
}

/** Where a deployment differs from what its flow says (floors.rs `differences`), as the server
 *  wrote each line: shown as it is, never worked out here, so every way of deploying says the same
 *  (the browser, `holon deploy`, `holon settings`, the terminal's Settings, the agents' tools). */
export const differencesSaid = (answer: { differences?: Difference[] } | null | undefined): string[] => (answer?.differences ?? []).map((d) => d.said);

/** A deploy's question, about its flow's floors and defaults: what a version's floors raise (asked
 *  for approval), then where the deployment would differ from what its flow says, each line as the
 *  server wrote it. Nothing when there is neither. */
export function differenceLines(preview: { raised?: string[]; differences?: Difference[] }): string[] {
  const lines: string[] = [];
  const raised = preview.raised ?? [];
  if (raised.length > 0) lines.push("", "Its flow's floors and defaults:", ...raised.map((l) => `• ${l}`));
  const differs = differencesSaid(preview);
  if (differs.length > 0) lines.push("", "Where its deployment differs from what its flow says (change it in Settings, in the bottom pane):", ...differs.map((l) => `• ${l}`));
  return lines;
}

type Dialogs = Pick<ReturnType<typeof useDialog>, "confirm">;

/** Change a deployment's settings from `was` to `now`, under the version it runs (`unit`): its
 *  preview first, what changes and what needs approving shown and confirmed, then asked as a
 *  deploy asks it; whoever may not approve it proposes it. What it says of the outcome; "" when
 *  the person didn't go on. */
export async function applySettings(slug: string, unit: string, was: DeploymentSettings, now: DeploymentSettings, dialog: Dialogs, actions: string[] = []): Promise<string> {
  const settings = { requirements: now.requirements ?? {}, browsers: now.browsers ?? [], ...(now.port !== undefined && now.port !== was.port ? { port: now.port } : {}) };
  const preview = await previewDeploy(slug, unit, settings.requirements, settings.browsers, settings.port);
  if (preview.refused) throw new Error(`this host can't grant that: ${preview.refused}`);
  const ask = preview.needs_approval;
  const notApproving = (await canOn(slug)).may("approve");
  const proposes = ask.length > 0 && notApproving !== true;
  const changes = settingsChanges(was, settings, actions);
  const lines = [proposes ? `Propose these settings for "${slug}"?` : `Change "${slug}"'s settings?`, "", ...(changes.length > 0 ? changes : ["nothing it may do changes"]).map((l) => `• ${l}`)];
  if (ask.length > 0) lines.push("", proposes ? "They need a person's approval to:" : "They need your approval to:", ...asksGrouped(ask).map((i) => `• ${ask.includes(i) ? saidAsText(i, describeItemSending(i, preview.sent)) : i}`));
  if (proposes) lines.push("", `You may not approve them (${notApproving}): they wait in Approvals for someone who may.`);
  // When it holds: a port at once, the rest from its next run.
  const moved = settings.port;
  const holds = settingsHold(moved, changes.length > (moved === undefined ? 0 : 1));
  lines.push("", holds);
  if (!(await dialog.confirm(lines.join("\n"), proposes ? "Propose" : ask.length > 0 ? "Approve and change" : "Change"))) return "";
  const done = await askSettings(slug, { ...settings, acknowledge: proposes ? [] : ask });
  return done.proposal ? "Proposed: the change waits in Approvals for someone who may approve it." : `Changed. ${holds}`;
}
