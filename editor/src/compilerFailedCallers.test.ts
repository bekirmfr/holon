// The editor's compiler failing while a saved flow is read says nothing of the flow.
//
// Guards: whoever reads a saved flow or a canvas to edit (reopen.ts's reopening, keptFlow.ts's
// takenDocument and savedDocumentLater) passes a compiler failure on as that failure: never as
// "not saved" (which opens the deployed version, or nothing), never as "not taken", never as a
// flow with an empty graph.
//
// Why: a worker that did not load made a reload reopen a saved draft's tab as its deployed
// version, and View -> Edit start from the deployed version in place of the saved draft, with no
// word (review of 2026-12-05). If it fails: a person edits the wrong version of their flow after
// the editor itself broke.

import { describe, expect, it, vi } from "vitest";

const fails = vi.hoisted(() => ({ with: null as unknown }));
vi.mock("./compiler", async (actual) => {
  const real = await actual<typeof import("./compiler")>();
  const failing = <T,>(): import("./compiler").Handle<T> => {
    const promise = Promise.reject(fails.with);
    promise.catch(() => undefined);
    return { promise, done: true, failed: true, error: fails.with, release: () => undefined };
  };
  return { ...real, compiled: () => Promise.reject(fails.with), requestVerdict: failing, requestChecked: failing, requestCompiled: failing };
});
vi.mock("./server", async (actual) => {
  const real = await actual<typeof import("./server")>();
  const { savedDocumentLater } = await import("./keptFlow");
  return {
    ...real,
    getFlow: async (name: string) => ({ name, text: "x", layout: null, saved_at_epoch_seconds: 1, document: await savedDocumentLater("x", null) }),
    listDeployments: async () => [{ slug: "pay" }],
  };
});

import { CompilerFailed } from "./compiler";
import { savedDocumentLater, takenDocument } from "./keptFlow";
import { reopening } from "./reopen";
import type { FlowDocument } from "./server";

const READERS: [string, () => Promise<unknown>][] = [
  ["a tab reopened after a reload", () => reopening("pay")],
  ["a saved flow's document", () => savedDocumentLater("x", null)],
  ["a canvas in view, to be edited", () => takenDocument({ nodes: [], edges: [], source: "x" } as unknown as FlowDocument)],
];

describe("a compiler failure while a flow is read is passed on as that", () => {
  for (const [what, read] of READERS) {
    it(what, async () => {
      fails.with = new CompilerFailed("The editor could not start working on your code (gone). Reload the page.");
      await expect(read()).rejects.toBe(fails.with);
    });
  }
  it("anything else is still what it was: a flow not saved reopens as its deployment, a text not taken is not edited", async () => {
    fails.with = new Error("line 1: nope");
    expect(await takenDocument({ nodes: [], edges: [], source: "x" } as unknown as FlowDocument)).toBeNull();
    expect((await savedDocumentLater("x", null)).nodes).toEqual([]);
  });
});
