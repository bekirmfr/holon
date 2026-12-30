import { describe, expect, it } from "vitest";
import { replaySummary, whyOf } from "./ReplayRuns";
import type { Replayed } from "./server";

const replayed = (same: number, differ: number, cant_tell: number, not_reached = 0): Replayed => ({ unit: "u", replayed: same + differ + cant_tell, same, differ, cant_tell, not_reached, runs: [] });

describe("a replay on recent runs, as its card says it", () => {
  it("counts what was replayed, leaving out what is none", () => {
    expect(replaySummary(replayed(17, 3, 0), "price")).toBe("20 replayed · 17 same · 3 differ");
    expect(replaySummary(replayed(2, 1, 1), "price")).toBe("4 replayed · 2 same · 1 differs · 1 can't tell");
    expect(replaySummary(replayed(3, 0, 0), "price")).toBe("3 replayed · 3 same");
    expect(replaySummary(replayed(0, 0, 0), "price")).toBe('"price" has no runs yet to replay the new version on.');
    expect(replaySummary(replayed(5, 1, 0, 14), "price")).toBe("6 replayed · 5 same · 1 differs · 14 not reached in time");
    expect(replaySummary(replayed(0, 0, 0, 20), "price")).toBe("20 not reached in time");
  });
  it("says why a run differs in one line", () => {
    expect(whyOf({ seq: 2, at_ms: 0, kind: "request", outcome: "differs", why: ["the new version answers with status code 422, where the run answered with 200", "the answer the new version gives is not the answer the run gave"] })).toBe(
      "the new version answers with status code 422, where the run answered with 200; the answer the new version gives is not the answer the run gave",
    );
    expect(whyOf({ seq: 1, at_ms: 0, kind: "tick", outcome: "same" })).toBe("");
  });
});
