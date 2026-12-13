// The time left the editor shows while it works (compileTimes.ts, Compiling.tsx).
//
// Guards: a time left is shown only when it stands on a time seen for the same kind of work at
// about the same size; otherwise none is (the bar moves, nothing is promised). And where one is
// shown, it is near the truth whatever way the kind's time really grows with size.
//
// Why: the estimate fell back on one figure (a compile of 936,000 characters, two minutes),
// carried by the square of the size to every kind of work, each of which measures its size its
// own way. A 2,000-node graph being written as code, 50 s of work, said "about 700 min left"
// (seen live, 2026-12-06).
//
// If it fails: a person is shown a time left that nothing supports, or one far from the truth.

import { beforeEach, describe, expect, it } from "vitest";
import { forgetTimes, NEAR, predictMs, progressOf, REACH, recordMs } from "./compileTimes";

// Every kind of request (compileWorker.ts's ops) and how it measures its size.
const KINDS: [string, string][] = [
  ["compile", "characters of text"],
  ["check", "characters of text"],
  ["whole", "characters of text"],
  ["format", "characters of text"],
  ["graph", "characters of text"],
  ["keep", "characters of text"],
  ["colours", "characters of text"],
  ["print", "characters of the canvas's JSON"],
  ["facts", "characters of the canvas's JSON"],
  ["tidy", "nodes"],
];
// The 2,000-node flow, as each kind measures it.
const BIG: Record<string, number> = { "characters of text": 900_000, "characters of the canvas's JSON": 17_500_000, nodes: 2_000 };

beforeEach(() => forgetTimes());

describe("with nothing sound to stand on, no time is predicted", () => {
  // What was seen before the request, none of it of this kind near this size.
  const HISTORIES: [string, (op: string, size: number) => void][] = [
    ["nothing seen at all", () => undefined],
    ["only every other kind seen, at this very size and flow", (op, size) => KINDS.filter(([k]) => k !== op).forEach(([k]) => recordMs(k, size, 3_000, "wr"))],
    ["this kind seen only on small flows", (op, size) => [400, 900, 2_500].forEach((s, i) => recordMs(op, Math.max(1, Math.round((size / 900_000) * s)), 20 + 10 * i, null))],
    ["this kind seen only far above", (op, size) => recordMs(op, size * REACH * 3, 60_000, null)],
    ["this flow's own last time, at a size far from the one now", (op, size) => recordMs(op, Math.max(1, Math.round(size / (REACH * 3))), 500, "wr")],
    ["one time seen just out of reach, with no curve", (op, size) => recordMs(op, Math.round(size * NEAR * 1.2), 5_000, null)],
    // Many times seen do not make a curve that reaches here: a kind's time does not follow one
    // power of its size over a thousand times (a floor of a millisecond at the small end alone
    // bent a curve through these to a third of the truth).
    ["many seen, from a thousandth of the size to four tenths of it", (op, size) => [0.001, 0.01, 0.1, 0.4].forEach((part, i) => recordMs(op, Math.max(1, Math.round(size * part)), 2 + 300 * i, null))],
  ];
  for (const [op, measure] of KINDS)
    for (const [history, seen] of HISTORIES)
      it(`${op} (${measure}): ${history}`, () => {
        const size = BIG[measure];
        seen(op, size);
        expect(predictMs(op, size, "wr")).toBeNull();
        expect(predictMs(op, size, null)).toBeNull();
      });

  it("the case seen: a graph written as code after only code was compiled says nothing, not 700 minutes", () => {
    recordMs("compile", 900_000, 2_000, "wr");
    recordMs("check", 900_000, 5_000, "wr");
    recordMs("whole", 900_000, 10_800, "wr");
    expect(predictMs("print", 17_500_000, "wr")).toBeNull();
  });

  it("no prediction shows no fraction, no time left, and is never 'taking longer than usual'", () => {
    for (const elapsed of [0, 400, 60_000, 3_600_000]) expect(progressOf(elapsed, null)).toEqual({ fraction: null, leftMs: null, over: false });
  });
});

// Times seen scatter (the machine was busy, the flow's shape differs): a curve through them must
// not carry the scatter far. Why: a fit through three points up to four times away, all on one
// side, with a power up to 3, could be out by tens of times (review of 2026-12-07).
// If it fails: a time left far from the truth is shown again, from an honest but noisy history.
describe("times that scatter do not carry a prediction far from the truth", () => {
  // A fixed scatter (no dice in a test): each time seen is off by one of these.
  const OFF = [1.35, 0.7, 1.3, 0.75, 1.25, 0.72, 1.33];
  const LAYOUTS: [string, number[]][] = [
    ["three, all smaller, up to four times away", [0.25, 0.35, 0.5]],
    ["three, all larger, up to four times away", [2, 3, 4]],
    ["three close together below", [0.26, 0.4, 0.55]],
    ["five around the size", [0.3, 0.6, 0.9, 1.5, 3]],
    ["four below and near", [0.25, 0.5, 0.7, 0.95]],
    ["seven over the whole reach", [0.25, 0.4, 0.7, 1.1, 1.8, 2.9, 4]],
  ];
  for (const [op, measure] of KINDS)
    for (const p of [0, 1, 2])
      for (const [what, parts] of LAYOUTS)
        for (const turn of [0, 1])
          // `own`: the time furthest from the size is this flow's own last one (it is carried
          // from further than any other, so it is the one that could say most).
          for (const own of [false, true])
          it(`${op}, size^${p}: ${what}${turn ? ", the scatter the other way" : ""}${own ? ", the furthest one this flow's own last" : ""}`, () => {
            const size = BIG[measure];
            const far = [...parts].sort((a, b) => Math.abs(Math.log(b)) - Math.abs(Math.log(a)))[0];
            const order = own ? [...parts.filter((x) => x !== far), far] : parts;
            order.forEach((part, i) => recordMs(op, Math.max(1, Math.round(size * part)), 3_000 * part ** p * (turn ? 1 / OFF[i] : OFF[i]), own && part === far ? "wr" : null));
            const said = predictMs(op, size, own ? "wr" : null);
            // None is always sound; one that is said is within three times.
            if (said === null) return;
            expect(said / 3_000).toBeLessThanOrEqual(3);
            expect(said / 3_000).toBeGreaterThanOrEqual(1 / 3);
          });
});

describe("a time predicted is near the truth, however the kind's time grows with size", () => {
  // The true time of a kind: a·size^p. Between not growing at all and the square.
  const POWERS = [0, 0.5, 1, 1.5, 2];
  // What was seen of the kind (sizes as parts of the size asked now), and whether this flow's own.
  const SEEN: [string, number[], boolean][] = [
    ["this flow's last time, at this size", [1], true],
    ["this flow's last time, the flow grown by half since", [1 / 1.5], true],
    ["one time of another flow, at twice the size", [NEAR], false],
    ["one time of another flow, at half the size", [1 / NEAR], false],
    ["several of other flows, small to near", [0.001, 0.01, 0.3, 0.6, 0.9], false],
    ["several of other flows, all larger", [1.5, 3, 6, 40], false],
    ["this flow's and others', over a range", [0.02, 0.3, 0.9], true],
  ];
  for (const [op, measure] of KINDS)
    for (const p of POWERS)
      for (const [what, parts, own] of SEEN)
        it(`${op}, time growing as size^${p}: ${what}`, () => {
          const size = BIG[measure];
          // 3 s at the size asked.
          const truth = (s: number) => 3_000 * (s / size) ** p;
          for (const part of parts) {
            const s = Math.max(1, Math.round(size * part));
            recordMs(op, s, truth(s), own && part === parts[parts.length - 1] ? "wr" : null);
          }
          const said = predictMs(op, size, "wr");
          expect(said).not.toBeNull();
          // Within two times: what one time seen, carried in proportion to twice or half its
          // size, can be out by.
          expect(said! / 3_000).toBeLessThanOrEqual(NEAR * 1.02);
          expect(said! / 3_000).toBeGreaterThanOrEqual(1 / (NEAR * 1.02));
        });
});
