// What a pane shows of a value: its first SHOWN characters, then how much more there is, as the
// console's panes say it (workbench/flow.rs's `shown`): `… 977 KiB more`. One rule for every place
// that shows a run's value (its page, view mode's panes, the steps' values, the state), so a run
// that took or answered a megabyte puts a few thousand characters on the page, not the megabyte.
// The whole value stays one click away where it is shown (⤢, the value view), and in the run's
// copy and export.

import type { WValue } from "./holon";
import { formatValue } from "./diagnostics";
import { sizeText } from "./storage";

/** The most characters of one value a pane shows (the console's `SHOWN`). */
export const SHOWN = 4_000;

/** How the part left out is said, after the part shown: the one place its words are. */
export const moreSaid = (bytes: number) => `… ${sizeText(bytes)} more`;

/** A value's text as shown: its first part, and the size in bytes (UTF-8) of what is left out
 *  (0 when it is shown whole). */
export type Cut = { head: string; rest: number };

/** The UTF-8 size of `s` from index `from`: what the console counts the rest in. */
function utf8Bytes(s: string, from: number): number {
  let n = 0;
  for (let i = from; i < s.length; i++) {
    const c = s.charCodeAt(i);
    if (c < 0x80) n += 1;
    else if (c < 0x800) n += 2;
    else if (c >= 0xd800 && c <= 0xdbff && i + 1 < s.length) {
      n += 4;
      i++;
    } else n += 3;
  }
  return n;
}

// A long text cut once, not at every render: the last few, by the text itself.
const cuts = new Map<string, Cut>();

/** `s` as a pane shows it: its first SHOWN characters (code points, as the console counts them),
 *  looking at no more of it than that when it fits. */
export function cut(s: string): Cut {
  // SHOWN code units or fewer are SHOWN characters or fewer.
  if (s.length <= SHOWN) return { head: s, rest: 0 };
  const known = cuts.get(s);
  if (known) return known;
  let i = 0;
  for (let n = 0; n < SHOWN && i < s.length; n++) {
    const c = s.charCodeAt(i);
    i += c >= 0xd800 && c <= 0xdbff && i + 1 < s.length ? 2 : 1;
  }
  const made = i >= s.length ? { head: s, rest: 0 } : { head: s.slice(0, i), rest: utf8Bytes(s, i) };
  if (cuts.size >= 32) cuts.delete(cuts.keys().next().value!);
  cuts.set(s, made);
  return made;
}

/** `s` cut, as one string: for a place that takes text only (a tooltip, a line of rows). */
export function shownText(s: string): string {
  const c = cut(s);
  return c.rest > 0 ? c.head + moreSaid(c.rest) : c.head;
}

// A value written out once, not at every render: by the value itself, kept while it is.
const written = new WeakMap<object, string>();

/** `formatValue(v)`, kept for the value: a run's values are written out once however often a
 *  pane draws them. */
export function formatted(v: WValue): string {
  let s = written.get(v);
  if (s === undefined) {
    s = formatValue(v);
    written.set(v, s);
  }
  return s;
}

/** A text as a pane shows it: its first part, and what is left out said after it. */
export function Shown({ text }: { text: string }) {
  const c = cut(text);
  return (
    <>
      {c.head}
      {c.rest > 0 && <span className="hl-shown__more">{moreSaid(c.rest)}</span>}
    </>
  );
}
