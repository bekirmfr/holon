// The text and the graph, linked by what each node is written as (docs/L4s/text-graph-link-L4.md):
// the node the cursor is on, and what of a text didn't run. Ranges are UTF-16 offsets, as
// CodeMirror counts them (compileHolon's `spans`).

import type { TextRange } from "./holonText";

/** The nodes the cursor at `at` is on: those with the smallest range holding it. Several nodes one
 *  expression lowers to (a `match` arm, a `when`) share its range and are picked together. */
export function pickAt(spans: Map<string, TextRange>, at: number): string[] {
  let best = Infinity;
  let picked: string[] = [];
  for (const [id, r] of spans) {
    if (r.to <= r.from || at < r.from || at > r.to) continue;
    const size = r.to - r.from;
    if (size < best) {
      best = size;
      picked = [id];
    } else if (size === best) picked.push(id);
  }
  return picked;
}

/** Of the nodes the cursor picked (`pickAt`: one range), the one view mode's side pane shows: the
 *  outermost that ran, the step the others written over that range lead into. What the lowering
 *  places for a step there leads into it: a pattern's const into its `equals`, the tie holding a
 *  read or a calculation to its line (stage 3) into its trigger. So the step shown is the one the
 *  most of them lead into, through the range's own wires; of several alike (what a statement
 *  places beside its expression: a case's 200, the guard passing its test on), the last that ran.
 *  Undefined when none of them ran. */
export function outermostRan(ids: string[], edges: { source: string; target: string }[], order: string[]): string | undefined {
  const at = new Map(order.map((id, i) => [id, i]));
  const ran = ids.filter((id) => at.has(id));
  if (ran.length === 0) return undefined;
  const group = new Set(ids);
  const feeds = new Map<string, Set<string>>();
  for (const e of edges) {
    if (e.source === e.target || !group.has(e.source) || !group.has(e.target)) continue;
    const to = feeds.get(e.source) ?? new Set<string>();
    feeds.set(e.source, to.add(e.target));
  }
  // What of the range leads into each node, through any number of its wires.
  const into = new Map<string, Set<string>>(ids.map((id) => [id, new Set<string>()]));
  for (const from of ids) {
    const seen = new Set<string>();
    const walk = [...(feeds.get(from) ?? [])];
    while (walk.length > 0) {
      const id = walk.pop()!;
      if (seen.has(id)) continue;
      seen.add(id);
      into.get(id)!.add(from);
      walk.push(...(feeds.get(id) ?? []));
    }
  }
  // One that leads into another of them is inside it, not the outermost.
  const outer = ran.filter((id) => (feeds.get(id)?.size ?? 0) === 0);
  return (outer.length > 0 ? outer : ran).reduce((best, id) => {
    const d = into.get(id)!.size - into.get(best)!.size;
    return d > 0 || (d === 0 && at.get(id)! > at.get(best)!) ? id : best;
  });
}

/** What to dim: each character whose innermost node (the smallest range over it) didn't run. Of
 *  several nodes written over the same range, one that ran keeps it lit, unless one is a step the
 *  run didn't reach (`unreached`): what is placed for that step there (its tie, the links past the
 *  steps before it) runs to find so. Characters no node is written over (keywords between
 *  statements, comments) are never dimmed. */
export function dimmed(spans: Map<string, TextRange>, ran: (id: string) => boolean, unreached: (id: string) => boolean = () => false): TextRange[] {
  const groups = new Map<string, { r: TextRange; ran: boolean }>();
  const off = new Set<string>();
  for (const [id, r] of spans) {
    if (r.to <= r.from) continue;
    const k = `${r.from}:${r.to}`;
    const g = groups.get(k) ?? { r, ran: false };
    g.ran ||= ran(id);
    if (unreached(id)) off.add(k);
    groups.set(k, g);
  }
  for (const k of off) groups.get(k)!.ran = false;
  // Widest first, so each narrower range overwrites the ones around it.
  const sorted = [...groups.values()].sort((a, b) => b.r.to - b.r.from - (a.r.to - a.r.from));
  const end = sorted.reduce((m, g) => Math.max(m, g.r.to), 0);
  const state = new Uint8Array(end); // 0: no node, 1: ran, 2: didn't
  for (const g of sorted) state.fill(g.ran ? 1 : 2, g.r.from, g.r.to);
  const out: TextRange[] = [];
  for (let i = 0; i < end; i++) {
    if (state[i] !== 2) continue;
    let j = i;
    while (j < end && state[j] === 2) j++;
    out.push({ from: i, to: j });
    i = j - 1;
  }
  return out;
}

/** What a value written beside a step says of its outputs: the step's value, never its failure.
 *  A step that can fail has a `failed` output after its value's (core's `FAILED`, read by
 *  `failed_output`), given exactly where the value isn't: what the failure is, not a value. So a
 *  name a read or a calculation gives (`const a = req.json.a`, `const t = a + b`) is noted with
 *  the one value it holds, as one given by a step that can't fail is. */
export function valueOutputs<V>(outputs: V[], ports: { name: string }[]): V[] {
  return outputs.length > 1 && ports.length === outputs.length && ports[ports.length - 1].name === "failed" ? outputs.slice(0, -1) : outputs;
}
