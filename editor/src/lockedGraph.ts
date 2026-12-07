// A locked graph takes no edit, by any route.
//
// While typed code is ahead of the graph (useTextPane.ts's `locked`: the code is being worked on,
// or was not taken), the graph is looked at, panned and zoomed, not edited: an edit made then is
// not in the code, and the code laid over the graph when it is taken drops it without a word.
// The mouse was held off by styles alone (styles.css, `.hl-work--text-ahead`), and the page's
// own actions each checked the lock; a node's own fields did not: Tab reached them, and what was
// typed there changed the graph (seen live, 2026-12-07).
//
// One rule, three places, all here:
// - `lookingOnly`: of the changes the graph library hands the page (every write a node, a wire or
//   a panel inside the graph makes arrives that way), only the ones that look pass;
// - `whenFree`: the page's own writes (a drop, a wire, tidy, group, the settings) go through a
//   setter that refuses while locked;
// - `holdOff`: the parts that edit (`LOCKED_PARTS`, the same list the styles hold the mouse off)
//   keep no focus and take no key.

/** The parts of the page that edit the graph. styles.css names the same ones (a test says so). */
// The flow's own graph and the panes that write to it, and no more: a graph drawn on a page
// laid over the editor (a review in Approvals, a flow's page) is another flow's and stays as it
// was, and the Inspector only reads (review of 2026-12-08). A composite's window is inside the
// flow's graph and is held with it, whole (CompositeOverlay.tsx's `held`): what is changed there
// could not be applied meanwhile.
export const LOCKED_PARTS = [
  ".hl-canvas__flow .react-flow__node",
  ".hl-canvas__flow .react-flow__edge",
  ".hl-canvas__flow .react-flow__handle",
  ".hl-canvas__flow .react-flow__panel.bottom.right",
  ".hl-palette",
  ".hl-settings",
];

/** The kinds of change that only look: what is selected, and what size a node measured. */
export const LOOKING = ["select", "dimensions"];

/** Of the library's changes to nodes or wires, the ones a locked graph still takes. */
export function lookingOnly<C extends { type: string }>(changes: C[]): C[] {
  return changes.filter((c) => LOOKING.includes(c.type));
}

/** `write`, refused while `locked()`. Answers whether it wrote: a caller that goes on to say
 *  the thing is done (a message, a mark that nothing is left to apply) says so only on true. */
export function whenFree<A extends unknown[]>(locked: () => boolean, write: (...args: A) => void): (...args: A) => boolean {
  return (...args) => {
    if (locked()) return false;
    write(...args);
    return true;
  };
}

type Looked = { nodes: object[]; edges: object[] };
const LOOKS = ["selected", "measured", "dragging"];
const looksOff = (xs: object[]) => JSON.stringify(xs.map((x) => Object.fromEntries(Object.entries(x).filter(([k]) => !LOOKS.includes(k)))));
/** `next` is `was` but for what only looks (what is selected, a measured size): the same rule as
 *  {@link lookingOnly}, for a graph that is written whole and not by the library's changes. */
export function looksOnly<G extends Looked>(was: G, next: G): boolean {
  const { nodes: wn, edges: we, ...wr } = was;
  const { nodes: nn, edges: ne, ...nr } = next;
  return was === next || (JSON.stringify(wr) === JSON.stringify(nr) && looksOff(wn) === looksOff(nn) && looksOff(we) === looksOff(ne));
}

type Held = { target: EventTarget | null; type: string; preventDefault(): void; stopPropagation(): void };

/** For focus arriving in, or a key pressed in, a locked part: the focus is let go and the key
 *  goes nowhere. Anything else on the page (the code, the lock's own buttons) is left alone. */
export function holdOff(e: Held): void {
  const at = e.target;
  if (!(at instanceof Element) || !at.closest(LOCKED_PARTS.join(","))) return;
  if (e.type === "keydown") {
    e.preventDefault();
    e.stopPropagation();
  }
  if (at instanceof HTMLElement || at instanceof SVGElement) at.blur();
}
