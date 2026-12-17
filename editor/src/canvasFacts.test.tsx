// What a large canvas declares, when working it out gets no answer in time: asked again where its
// sentence says "Try again", and only there.
//
// Guards:
// - where the facts got no answer in time, the sentence shown (the Try tab, the Replay tab) has a
//   Try again button beside it; pressed, the same facts are asked again by the same request path,
//   given twice as long as the last time, and the answer is taken: the graph's facts are back and
//   it makes a version again (what Deploy, Replay and the request tester need);
//   - asked again and given up again: the same sentence, the same button;
//   - meanwhile, nothing deploys against the graph: no version, "Still loading the graph…", no
//     button;
// - a save or a deploy pressed where they got no answer in time asks them again (their notice
//   says Try again), and takes the answer; one that gets none again fails the same;
// - a failure whose sentence says otherwise (the compiler stopped, its worker failed, it did not
//   load, it is of another version) has no button, and a save or a deploy does not ask again;
// - an answer to facts asked again in one tab, coming after another tab is shown, is not taken
//   into that tab: it keeps its own.
//
// Why: the owner (2026-12-13) chose a Try again where a big graph's facts could not be worked out,
// over a sentence telling a person to change the graph to have them asked again.
//
// If it fails: a person is told to press Try again where nothing does it, or pressing it does
// nothing, or meets the same limit blindly; or a graph's facts, its version and its Deploy stay
// gone until it is changed; or one tab's facts are shown in another.

import { readFileSync } from "node:fs";
import { join } from "node:path";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import { Evaluator, compile_steps, initSync } from "../wasm/holon_wasm.js";
import type { WorkerAsk, WorkerSaid } from "./compileWorker";

const WASM = new WebAssembly.Module(readFileSync(join(process.cwd(), "wasm", "holon_wasm_bg.wasm")));
initSync({ module: WASM });
vi.setConfig({ testTimeout: 30_000 });
beforeAll(() => {
  (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
});

type Sent = { id: number; ask: WorkerAsk };
class FakeWorker {
  static all: FakeWorker[] = [];
  onmessage: ((e: { data: WorkerSaid }) => void) | null = null;
  onerror: ((e: unknown) => void) | null = null;
  waiting: Sent[] = [];
  ended = false;
  constructor() {
    FakeWorker.all.push(this);
  }
  postMessage(m: Sent) {
    this.waiting.push(m);
  }
  terminate() {
    this.ended = true;
    this.waiting = [];
  }
}
const tick = (ms = 5) => new Promise((r) => setTimeout(r, ms));
const asked = () => FakeWorker.all.flatMap((w) => (w.ended ? [] : w.waiting.filter((m) => m.ask.op === "facts")));
/** The facts request waiting, and the worker it went to. */
function waitingFacts() {
  const w = FakeWorker.all.find((x) => !x.ended && x.waiting[0]?.ask.op === "facts");
  expect(w, "the graph's facts are asked").toBeTruthy();
  return { w: w!, m: w!.waiting[0] };
}

type Derived = { serverHash: string | null; errors: string[] };
type Facts = { derived: Derived; failed?: unknown; tab?: string };
/** What the worker answers for the canvas of `tab`. */
const answerOf = (tab: string): Facts => ({ derived: { serverHash: `unit of ${tab}`, errors: [] }, tab });

// Each way the facts fail but by time: what happens to the worker, and the sentence's middle.
const OTHER_VERSION = (() => {
  try {
    compile_steps({ text: "", layout: null, version: "another" });
  } catch (e) {
    return e instanceof Error ? e.message : String(e);
  }
  throw new Error("the bridge answered a request made for another compiler");
})();
type W = typeof import("./compilingWords").WORDS;
const OTHER_WAYS: [string, (w: FakeWorker, m: Sent) => void, (words: W) => string][] = [
  ["its wasm did not load", (w, m) => w.onmessage?.({ data: { id: m.id, ok: false, error: "Failed to fetch", ms: 0, fatal: true, load: true } }), (x) => x.notLoaded("Failed to fetch")],
  ["its worker failed", (w) => w.onerror?.({ message: "out of memory" }), (x) => x.workerFailed("out of memory")],
  ["the wasm trapped", (w, m) => w.onmessage?.({ data: { id: m.id, ok: false, error: "unreachable", ms: 1, fatal: true } }), (x) => x.stopped("unreachable")],
  ["it is another version than the page", (w, m) => w.onmessage?.({ data: { id: m.id, ok: false, error: OTHER_VERSION, ms: 1 } }), (x) => x.otherVersion],
];

let root: Root | null = null;
afterEach(() => {
  act(() => root?.unmount());
  root = null;
  vi.unstubAllGlobals();
});

/** A large canvas's facts, asked as App.tsx asks them, shown where App.tsx shows them (the
 *  Replay tab and the request tester), in the tab `tab`. */
async function opened() {
  FakeWorker.all = [];
  vi.resetModules();
  vi.stubGlobal("Worker", FakeWorker);
  (await import("../wasm/holon_wasm.js")).initSync({ module: WASM });
  const compiler = await import("./compiler");
  const { useCanvasFacts } = await import("./canvasFacts");
  const { WORDS } = await import("./compilingWords");
  const { ReplayDraft } = await import("./BottomPane");
  const { TryRequest } = await import("./TryRequest");
  expect(compiler.BACKGROUND).toBe(true);
  // A request is given 300 ms here, not minutes.
  compiler.LIMITS.hangMinMs = 300;
  compiler.LIMITS.hangTimes = 0;
  const ev = new Evaluator();
  const took: string[] = [];
  const seen: { derived: Derived | null; settled: ((o: { wait: boolean }) => Promise<unknown>) | null } = { derived: null, settled: null };
  // One `of` per tab, as App.tsx's `factsOf` (a new one when the canvas or the tab changes).
  const ofs = new Map<string, object>();
  function Probe({ tab }: { tab: string }) {
    if (!ofs.has(tab)) ofs.set(tab, {});
    const facts = useCanvasFacts<Facts>(
      true,
      ofs.get(tab)!,
      () => compiler.requestFacts<Facts>(() => ({ tab }), "8101", [[], [], [], undefined], () => answerOf(tab), { by: "graph facts" }),
      (f) => took.push(f.tab!),
      (e) => ({ derived: { serverHash: null, errors: [WORDS.failedGraph(compiler.stoppedSaid(e))] }, failed: e }),
    );
    const derived = facts.now?.derived ?? { serverHash: null, errors: [WORDS.readingCanvas] };
    seen.derived = derived;
    seen.settled = facts.settled;
    const onAgain = facts.again ?? undefined;
    return (
      <>
        <div data-pane="replay">
          <ReplayDraft slug="big" deployed unit={derived.serverHash} why={derived.errors.join("; ")} onAgain={onAgain} shown={false} replay={() => new Promise(() => undefined)} />
        </div>
        <div data-pane="try">
          <TryRequest ev={ev} endpoints={[]} errors={derived.errors} onAgain={onAgain} liveSlug="" />
        </div>
      </>
    );
  }
  const host = document.createElement("div");
  root = createRoot(host);
  const show = (tab: string) => act(() => root!.render(<Probe tab={tab} />));
  show("one");
  await act(async () => {
    await tick(20);
  });
  /** The buttons saying Try again, in each pane. */
  const buttons = () =>
    (["replay", "try"] as const).map((p) => [...host.querySelectorAll(`[data-pane="${p}"] button`)].filter((b) => b.textContent === WORDS.again) as HTMLButtonElement[]);
  const text = (p: "replay" | "try") => host.querySelector(`[data-pane="${p}"]`)!.textContent ?? "";
  /** The facts waiting get no answer: given up past the limit (`ms`, longer than it). */
  const unanswered = async (ms = 400) => {
    waitingFacts();
    await act(async () => {
      await tick(ms);
    });
  };
  const answered = async () => {
    const { w, m } = waitingFacts();
    const tab = (JSON.parse((m.ask as { doc: string }).doc) as { tab: string }).tab;
    await act(async () => {
      w.waiting.shift();
      w.onmessage?.({ data: { id: m.id, ok: true, value: answerOf(tab), ms: 1 } });
      await tick(20);
    });
  };
  return { compiler, WORDS, seen, took, show, buttons, text, unanswered, answered };
}
type Opened = Awaited<ReturnType<typeof opened>>;
const failedSaid = (o: Opened) => o.WORDS.failedGraph(o.WORDS.tookTooLong);
/** Given up: the sentence with Try again, and a button beside it in each pane. */
function saysTryAgain(o: Opened) {
  expect(o.seen.derived).toEqual({ serverHash: null, errors: [failedSaid(o)] });
  expect(failedSaid(o)).toContain(`${o.WORDS.again}, or reload the page.`);
  for (const p of ["replay", "try"] as const) expect(o.text(p)).toContain(failedSaid(o));
  expect(o.buttons().map((b) => b.length)).toEqual([1, 1]);
}
/** Being worked out: no version to deploy, saying so, no button. */
function loading(o: Opened) {
  expect(o.seen.derived).toEqual({ serverHash: null, errors: [o.WORDS.readingCanvas] });
  expect(o.buttons().map((b) => b.length)).toEqual([0, 0]);
}

describe("a large graph's facts that got no answer in time are asked again where it says Try again", () => {
  for (const pane of [0, 1] as const) {
    it(`Try again in the ${pane === 0 ? "Replay tab" : "request tester"}: asked again, answered, taken; the graph makes a version again`, async () => {
      const o = await opened();
      await o.unanswered();
      saysTryAgain(o);
      expect(asked()).toHaveLength(0);
      act(() => o.buttons()[pane][0].click());
      await act(async () => {
        await tick(20);
      });
      expect(asked(), "asked again, by the same request path").toHaveLength(1);
      loading(o);
      await o.answered();
      expect(o.seen.derived).toEqual(answerOf("one").derived);
      expect(o.took).toEqual(["one"]);
      expect(o.buttons().map((b) => b.length)).toEqual([0, 0]);
      expect(o.text("replay")).not.toContain("can't be replayed");
    });
  }

  it("asked again, it is given twice as long; given up again: the same sentence and button", async () => {
    const o = await opened();
    await o.unanswered();
    act(() => o.buttons()[0][0].click());
    // Past the first limit (300 ms), not given up: it is given 600.
    await act(async () => {
      await tick(450);
    });
    loading(o);
    await act(async () => {
      await tick(300);
    });
    saysTryAgain(o);
    // And again, answered at last.
    act(() => o.buttons()[1][0].click());
    await act(async () => {
      await tick(20);
    });
    await o.answered();
    expect(o.seen.derived).toEqual(answerOf("one").derived);
  });

  for (const wait of [true, false]) {
    const what = wait ? "save" : "deploy";
    it(`a ${what} pressed where they got no answer asks them again and takes the answer`, async () => {
      const o = await opened();
      await o.unanswered();
      let out: unknown = "pending";
      void o.seen.settled!({ wait }).then((v) => (out = v));
      await act(async () => {
        await tick(20);
      });
      expect(asked()).toHaveLength(1);
      expect(out).toBe("pending");
      loading(o);
      await o.answered();
      expect(out).toBeUndefined();
      expect(o.seen.derived).toEqual(answerOf("one").derived);
    });
    it(`a ${what} pressed where they got no answer, given none again: fails the same, said the same`, async () => {
      const o = await opened();
      await o.unanswered();
      let out: unknown = "pending";
      void o.seen.settled!({ wait }).then((v) => (out = v));
      await act(async () => {
        await tick(20);
      });
      await o.unanswered(700);
      expect(out).toBeInstanceOf(Error);
      expect(o.compiler.stoppedSaid(out)).toBe(o.WORDS.tookTooLong);
      saysTryAgain(o);
    });
  }

  it("a deploy pressed while they are still worked out does not wait for them", async () => {
    const o = await opened();
    let out: unknown = "pending";
    void o.seen.settled!({ wait: false }).then((v) => (out = v));
    await act(async () => {
      await tick(20);
    });
    expect(out).toBeUndefined();
    expect(asked()).toHaveLength(1);
    loading(o);
  });

  for (const [how, way, middle] of OTHER_WAYS) {
    it(`${how}: said without Try again, no button, and a save or a deploy does not ask again`, async () => {
      const o = await opened();
      const { w, m } = waitingFacts();
      await act(async () => {
        w.waiting.shift();
        way(w, m);
        await tick(20);
      });
      const said = o.WORDS.failedGraph(middle(o.WORDS));
      expect(o.seen.derived).toEqual({ serverHash: null, errors: [said] });
      expect(said).not.toContain(o.WORDS.again);
      expect(o.buttons().map((b) => b.length)).toEqual([0, 0]);
      for (const wait of [true, false]) {
        const out = await o.seen.settled!({ wait });
        expect(out, `${wait ? "save" : "deploy"}: fails as it failed`).toBeInstanceOf(Error);
      }
      await act(async () => {
        await tick(20);
      });
      expect(asked(), "not asked again").toHaveLength(0);
    });
  }

  it("asked again in one tab, answered after another tab is shown: not taken into that tab", async () => {
    const o = await opened();
    await o.unanswered();
    act(() => o.buttons()[0][0].click());
    await act(async () => {
      await tick(20);
    });
    const first = waitingFacts();
    // Another tab shown before the answer: its own facts are asked.
    o.show("two");
    await act(async () => {
      await tick(20);
    });
    loading(o);
    // The first tab's answer comes now.
    await act(async () => {
      first.w.waiting.shift();
      first.w.onmessage?.({ data: { id: first.m.id, ok: true, value: answerOf("one"), ms: 1 } });
      await tick(20);
    });
    expect(o.took).not.toContain("one");
    expect(o.seen.derived?.serverHash).not.toBe(answerOf("one").derived.serverHash);
    await o.answered();
    expect(o.seen.derived).toEqual(answerOf("two").derived);
    expect(o.took).toEqual(["two"]);
  });
});
