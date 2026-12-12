// What the Overview and Flows say of the host (OverviewPage.tsx, FlowsPage.tsx), from its summary
// (GET /summary): the tiles' words, a flow's bars hour by hour, how long runs took, when a flow
// last ran, and the line under the title. Pure, so tested without a browser.

import type { ChainCheck, ListCheck, Summary } from "./server";

/** The share of runs that failed, as a tile says it: "0%", "0.2%", "25%"; "–" with no runs. */
export function failedShare(runs: number, failed: number): string {
  if (runs === 0) return "–";
  const pct = (failed / runs) * 100;
  if (failed > 0 && pct < 0.1) return "<0.1%";
  return `${pct >= 10 || Number.isInteger(pct) ? Math.round(pct) : pct.toFixed(1)}%`;
}

/** How many flows run, of all deployed: "7 of 9". */
export function liveOf(t: Summary["totals"]): string {
  return `${t.running} of ${t.running + t.paused + t.stopped}`;
}

/** How long a run took, as a table says it: "0.4 ms", "12 ms", "1.3 s", "2 min"; "–" for none. */
export function tookSaid(ms: number | null | undefined): string {
  if (ms === null || ms === undefined || !Number.isFinite(ms)) return "–";
  if (ms < 10) return `${ms.toFixed(1)} ms`;
  if (ms < 999.5) return `${Math.round(ms)} ms`;
  if (ms < 60_000) return `${(ms / 1000).toFixed(1)} s`;
  return `${Math.round(ms / 60_000)} min`;
}

/** When a flow last ran: its newest run on record's start, from its summary; none when it has
 *  none on record. */
export function lastRun(slug: string, s: Summary): number | null {
  return s.deployments.find((d) => d.slug === slug)?.last_ms ?? null;
}

const lines = (n: number) => `${n} line${n === 1 ? "" : "s"}`;

/** A record the check reads a line at a time, as a person calls it. */
export function listCalled(list: string): string {
  return list === "activity" ? "activity list" : list === "secrets history" ? "secrets' change history" : list;
}

/** One record as the check found it: its fact's value, red or not, and the sentence that says
 *  why (empty when every line can be read). */
export function listSaid(l: ListCheck): { value: string; bad: boolean; sentence: string } {
  const called = listCalled(l.list);
  if (l.not_read) return { value: "couldn't be read", bad: true, sentence: `The ${called} couldn't be read.` };
  if (l.unreadable === 0) return { value: "every line readable", bad: false, sentence: "" };
  const changed = l.unreadable - l.key_missing;
  const why = [l.key_missing > 0 ? `${l.key_missing} under a key this key file doesn't have` : "", changed > 0 ? `${changed} changed or not written by this server` : ""].filter(Boolean).join(", ");
  return { value: `${lines(l.unreadable)} can't be read`, bad: true, sentence: `${lines(l.unreadable)} of the ${called} can't be read: ${why}.` };
}

/** The run log's state, by one rule for every place that says it (the Overview's tile and facts,
 *  the host card, the status bar, the check's toast): a break in a run log, a line of the server's
 *  records that can't be read, and a record that couldn't be read at all each make it bad, and
 *  each is said as what it is, never one as another. By the last check if there was one, else as
 *  the logs were read and written (which knows only breaks). */
export function logSaid(chain: Pick<Summary["chain"], "breaks" | "checked">): { value: string; bad: boolean; sentences: string[] } {
  const c = chain.checked;
  const breaks = c ? c.breaks.length : chain.breaks;
  const lists = c?.lists ?? [];
  const unreadable = lists.reduce((n, l) => n + l.unreadable, 0);
  const notRead = lists.filter((l) => l.not_read).length;
  const parts = [
    breaks > 0 ? `${breaks} break${breaks === 1 ? "" : "s"}` : "",
    unreadable > 0 ? `${lines(unreadable)} can't be read` : "",
    notRead > 0 ? `${notRead} record${notRead === 1 ? "" : "s"} couldn't be read` : "",
  ].filter(Boolean);
  return { value: parts.length ? parts.join(", ") : "intact", bad: parts.length > 0, sentences: lists.map((l) => listSaid(l).sentence).filter(Boolean) };
}

/** The run log tile: by `logSaid`, with when it was checked (and why it is red) on hover. */
export function chainSaid(chain: Summary["chain"], time: (ms: number) => string): { value: string; label: string; bad: boolean } {
  const c = chain.checked;
  const log = logSaid(chain);
  const when = c ? `run log, checked ${time(c.at_ms)}` : "run log, as written (not checked yet)";
  return { value: log.value, label: [when, ...log.sentences].join(". "), bad: log.bad };
}

/** What the check's note says (Check now, the palette's Check the run log): the runs it read and
 *  whether every line names the one before, then each record it couldn't read all of. */
export function checkSaid(c: ChainCheck): { text: string; bad: boolean } {
  const runs = c.breaks.length
    ? `Checked ${c.runs.toLocaleString()} runs: the chain breaks at ${c.breaks.map((b) => `${b.slug} run ${b.seq}`).join(", ")}.`
    : `Checked ${c.runs.toLocaleString()} runs: every line names the one before it.`;
  const log = logSaid({ breaks: 0, checked: c });
  return { text: [runs, ...log.sentences].join(" "), bad: log.bad };
}

/** One flow's hours as bars: each its share of the busiest hour (0 to 1, at least a sliver for an
 *  hour that ran), red where a run failed. */
export function bars(runs: number[], failed: number[]): { height: number; bad: boolean }[] {
  const most = Math.max(1, ...runs);
  return runs.map((n, i) => ({ height: n === 0 ? 0 : Math.max(0.08, n / most), bad: (failed[i] ?? 0) > 0 }));
}

/** A flow's hours in words, for those who don't see the bars. */
export function hoursSaid(runs: number[], failed: number[]): string {
  const n = runs.reduce((a, b) => a + b, 0);
  const f = failed.reduce((a, b) => a + b, 0);
  return `${n.toLocaleString()} run${n === 1 ? "" : "s"}${f > 0 ? `, ${f.toLocaleString()} failed` : ""} in the last ${runs.length} hours`;
}

/** "Good morning" before noon, "Good afternoon" until six, "Good evening" after. */
export function greeting(hour: number): string {
  return hour < 12 ? "Good morning" : hour < 18 ? "Good afternoon" : "Good evening";
}

/** The line under the title: how many flows, what waits for approval, and the runs that wait. */
export function hostLine(flows: number, approvals: number, waiting: number): string {
  const parts = [`${flows} flow${flows === 1 ? "" : "s"} on this host.`];
  parts.push(approvals === 0 ? "Nothing waits for approval." : `${approvals === 1 ? "One thing waits" : `${approvals} things wait`} for approval.`);
  if (waiting > 0) parts.push(`${waiting} run${waiting === 1 ? " waits" : "s wait"} for an approval or an event.`);
  return parts.join(" ");
}
