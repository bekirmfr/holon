// How long a compile is expected to take, for the indicator (Compiling.tsx): the compiler says
// nothing while it works (one call into the wasm), so what is shown is time gone by against a
// prediction, and said to be one. The prediction, in order: this flow's last finished compile in
// this session (scaled to the text's size now); else a curve of time against text size fitted to
// the compiles this browser has seen with this release; else a default.

declare const __HOLON_RELEASE__: string;

type Seen = { op: string; size: number; ms: number };

const KEY = `holon.compileTimes.${typeof __HOLON_RELEASE__ === "string" ? __HOLON_RELEASE__ : "dev"}`;
const KEEP = 60;
/** How time grows with size where nothing better is known: measured near the square (rc.39). */
const DEFAULT_POWER = 2;
/** A default compile: the largest flow measured (936,000 characters) took about two minutes. */
const DEFAULT = { size: 936_000, ms: 122_000 };
/** How far from a size seen its time still says something: four times smaller or larger. */
const REACH = 4;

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

/** ms = a·size^b through what was seen of `op` (least squares on the logarithms), when there is
 *  enough of it over enough sizes to say; else null. */
export function fitted(op: string, all: Seen[] = load()): { a: number; b: number } | null {
  const pts = all.filter((s) => s.op === op && s.size > 0 && s.ms > 0);
  if (pts.length < 3) return null;
  const sizes = pts.map((p) => p.size);
  if (Math.max(...sizes) < 2 * Math.min(...sizes)) return null;
  const xs = pts.map((p) => Math.log(p.size));
  const ys = pts.map((p) => Math.log(p.ms));
  const mx = xs.reduce((s, x) => s + x, 0) / xs.length;
  const my = ys.reduce((s, y) => s + y, 0) / ys.length;
  const sxx = xs.reduce((s, x) => s + (x - mx) ** 2, 0);
  if (sxx === 0) return null;
  const b = Math.min(3, Math.max(0.5, xs.reduce((s, x, i) => s + (x - mx) * (ys[i] - my), 0) / sxx));
  return { a: Math.exp(my - b * mx), b };
}

/** How long `op` on a text of `size` characters is expected to take. */
export function predictMs(op: string, size: number, flow: string | null): number {
  const fit = fitted(op);
  const power = fit?.b ?? DEFAULT_POWER;
  const mine = flow === null ? undefined : last.get(`${op} ${flow}`);
  if (mine) return Math.max(50, mine.ms * (Math.max(size, 1) / mine.size) ** power);
  // What was seen says something only near its own sizes: a 400-character flow's 80 ms, carried
  // to 900,000 characters by any curve, was out by thousands (seen on a very large flow).
  const near = load().filter((s) => s.op === op && size <= s.size * REACH && size >= s.size / REACH);
  if (fit && near.length > 0) return Math.max(50, fit.a * Math.max(size, 1) ** fit.b);
  const any = near.sort((a, b) => Math.abs(Math.log(a.size / size)) - Math.abs(Math.log(b.size / size)))[0] ?? DEFAULT;
  return Math.max(50, any.ms * (Math.max(size, 1) / any.size) ** DEFAULT_POWER);
}

/** What to show `elapsed` ms into something expected to take `predicted`: how full the bar is
 *  (it follows the time up to nine tenths, then slows and never fills: only the answer fills it),
 *  the time left as predicted (null once past it), and whether it is past. Never goes back as
 *  time goes on. */
export function progressOf(elapsed: number, predicted: number): { fraction: number; leftMs: number | null; over: boolean } {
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
