// How long a request to the compiler is expected to take, for the indicator (Compiling.tsx): the
// compiler says nothing while it works (one call into the wasm), so what is shown is time gone by
// against a prediction, and said to be one.
//
// One rule: a prediction stands on a time seen for the same kind of work at about the same size,
// or there is none (`null`), and then no time left is shown. Kinds are not carried to one another:
// each measures its size its own way (a text's characters for compile, check, format…; the
// canvas's JSON for print and facts, some twenty times longer for the same flow; the node count
// for tidy), and takes its own time. What a prediction stands on, in order:
// - this flow's last finished request of the kind in this session, when the size now is within
//   `REACH` of it (a `NEAR` of it where no curve is fitted);
// - a curve of time against size fitted to the times this browser has seen of the kind, with this
//   release, within `REACH` of the size (three or more, over a doubling of size), where the size
//   lies among them or within `NEAR` of them (not carried further from one side), and held to
//   what the nearest of them allows for any growth between none and the square;
// - the nearest time seen of the kind within `NEAR` of the size, carried in proportion.
// Times seen far from the size say nothing about it, not even through a curve: a kind's time does
// not follow one power of its size from a 400-character flow to a 900,000-character one.
//
// Why none rather than a default: the default was one compile's time (936,000 characters, two
// minutes, before the compiler was made fast) carried by the square of the size to every kind.
// For a 2,000-node canvas being written as text (a JSON of some 17 million characters, 50 s
// real) it said "about 700 min left" (seen live, 2026-12-06), and ten times that as the time
// limit turned the limit off.

declare const __HOLON_RELEASE__: string;

type Seen = { op: string; size: number; ms: number };

const KEY = `holon.compileTimes.${typeof __HOLON_RELEASE__ === "string" ? __HOLON_RELEASE__ : "dev"}`;
const KEEP = 60;
/** How far from a size seen a fitted curve still says something: four times smaller or larger. */
export const REACH = 4;
/** How far one time seen is carried without a curve: to twice or half its size, in proportion.
 *  Whatever the true growth between none and the square, that is out by at most two times. */
export const NEAR = 2;
const within = (size: number, of: number, times: number) => size <= of * times && size >= of / times;

let seen: Seen[] | null = null;
const last = new Map<string, Seen>();

function load(): Seen[] {
  if (seen) return seen;
  try {
    const read = JSON.parse(localStorage.getItem(KEY) ?? "[]") as Seen[];
    seen = Array.isArray(read) ? read.filter((s) => typeof s?.size === "number" && typeof s?.ms === "number" && typeof s?.op === "string") : [];
  } catch {
    seen = [];
  }
  return seen;
}

/** A request answered: `ms` for a text of `size` characters. */
export function recordMs(op: string, size: number, ms: number, flow: string | null) {
  if (!(size > 0) || !(ms >= 0)) return;
  const s = { op, size, ms: Math.max(ms, 1) };
  if (flow !== null) last.set(`${op} ${flow}`, s);
  const all = load();
  all.push(s);
  if (all.length > KEEP) all.splice(0, all.length - KEEP);
  try {
    localStorage.setItem(KEY, JSON.stringify(all));
  } catch {
    // Not remembered past this page, then.
  }
}

/** ms = a·size^b through what was seen of `op` within `REACH` of `size` (least squares on the
 *  logarithms), when there is enough of it over enough sizes to say; else null. */
export function fitted(op: string, size: number, all: Seen[] = load()): { a: number; b: number } | null {
  const pts = all.filter((s) => s.op === op && s.size > 0 && s.ms > 0 && within(size, s.size, REACH));
  if (pts.length < 3) return null;
  const sizes = pts.map((p) => p.size);
  if (Math.max(...sizes) < 2 * Math.min(...sizes)) return null;
  // All on one side and further than a time alone is carried: a curve through times that
  // scatter says little out there (three of them, each a third off, were out by tens of times).
  if (size > Math.max(...sizes) * NEAR || size < Math.min(...sizes) / NEAR) return null;
  const xs = pts.map((p) => Math.log(p.size));
  const ys = pts.map((p) => Math.log(p.ms));
  const mx = xs.reduce((s, x) => s + x, 0) / xs.length;
  const my = ys.reduce((s, y) => s + y, 0) / ys.length;
  const sxx = xs.reduce((s, x) => s + (x - mx) ** 2, 0);
  if (sxx === 0) return null;
  const b = Math.min(2, Math.max(0, xs.reduce((s, x, i) => s + (x - mx) * (ys[i] - my), 0) / sxx));
  return { a: Math.exp(my - b * mx), b };
}

/** How long `op` at `size` (as the kind measures it) is expected to take; null when nothing seen
 *  of the kind near that size says. */
export function predictMs(op: string, size: number, flow: string | null): number | null {
  if (!(size > 0)) return null;
  const fit = fitted(op, size);
  const mine = flow === null ? undefined : last.get(`${op} ${flow}`);
  const byNearness = (a: Seen, b: Seen) => Math.abs(Math.log(a.size / size)) - Math.abs(Math.log(b.size / size));
  if (fit) {
    // With a curve, this flow's own last time is carried along it from as far as REACH; without
    // one it is carried in proportion, from no further than NEAR (below).
    const said = mine && within(size, mine.size, REACH) ? mine.ms * (size / mine.size) ** fit.b : fit.a * size ** fit.b;
    // What either may claim: no more and no less than the nearest time seen allows, whatever
    // the growth between none and the square. The flow's own last time went round this, and a
    // quarter of the size on a square curve said sixteen times it (review of 2026-12-08).
    const near = load().filter((s) => s.op === op && s.size > 0 && s.ms > 0 && within(size, s.size, REACH)).sort(byNearness)[0];
    const square = near.ms * (size / near.size) ** 2;
    return Math.max(50, Math.min(Math.max(near.ms, square), Math.max(Math.min(near.ms, square), said)));
  }
  if (mine && within(size, mine.size, NEAR)) return Math.max(50, (mine.ms * size) / mine.size);
  const nearest = load().filter((s) => s.op === op && s.size > 0 && within(size, s.size, NEAR)).sort(byNearness)[0];
  return nearest ? Math.max(50, (nearest.ms * size) / nearest.size) : null;
}

/** What to show `elapsed` ms into something expected to take `predicted`: how full the bar is
 *  (it follows the time up to nine tenths, then slows and never fills: only the answer fills it),
 *  the time left as predicted (null once past it), and whether it is past. Never goes back as
 *  time goes on. With no prediction (`null`) nothing is known: no fraction to show, no time left,
 *  and never "past". */
export function progressOf(elapsed: number, predicted: number | null): { fraction: number | null; leftMs: number | null; over: boolean } {
  if (predicted === null) return { fraction: null, leftMs: null, over: false };
  const r = Math.max(0, elapsed) / Math.max(predicted, 1);
  const fraction = r < 0.9 ? r : 0.9 + 0.09 * (1 - Math.exp(-(r - 0.9) / 0.6));
  return { fraction, leftMs: r < 1 ? predicted - elapsed : null, over: r >= 1 };
}

/** A time left, in words a person reads at a glance: "about 12 s", "about 1 min 40 s". */
export function about(ms: number): string {
  const s = Math.max(1, Math.round(ms / 1000));
  if (s < 60) return `about ${s} s`;
  const m = Math.floor(s / 60);
  const rest = Math.round((s % 60) / 10) * 10;
  return rest === 0 || rest === 60 ? `about ${rest === 60 ? m + 1 : m} min` : `about ${m} min ${rest} s`;
}

/** For the tests. */
export function forgetTimes() {
  seen = [];
  last.clear();
}
