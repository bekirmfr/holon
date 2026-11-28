import { describe, expect, it } from "vitest";
import { usesIn } from "./holonUsage";

const doc = (sources: [string, number][]) => ({ nodes: [{ data: {} }, ...sources.map(([flow, savedAt]) => ({ data: { source: { flow, savedAt } } }))] });

describe("what a flow places from saved flows", () => {
  it("reads what a document places", () => {
    expect(usesIn(doc([["slugify", 20], ["slugify", 20]]))).toEqual([
      { flow: "slugify", saved_at: 20 },
      { flow: "slugify", saved_at: 20 },
    ]);
  });

  it("counts no node whose source is a place in the text, not a saved flow", () => {
    // The lowering marks a node's place in its text under the same key (lower.rs).
    expect(usesIn({ nodes: [{ data: { source: { line: 3, col: 1, endLine: 3, endCol: 9 } } }] })).toEqual([]);
  });
});
