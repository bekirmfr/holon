// Guards: a run's values are shown cut, wherever the editor shows a whole run (its page, view
// mode's Details, Timeline, Compare, the Inspector's state and node, the full state, the flow's
// state): the first SHOWN characters of each, and how much more there is, as the console says it.
// Why: a run's page put a 1 MB answer and a 1 MB request whole into the page: 2 million
// characters, the page frozen a third of a second each time it was opened.
// If it fails: a place shows a run's value without going through shown.tsx (`Shown`, `ShownWhole`,
// `shownText`, or Field there). Put it through one of them; never cut it after the page has it.

import { readFileSync } from "node:fs";
import { join } from "node:path";
import { act, type ReactNode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import { initSync } from "../wasm/holon_wasm.js";
import type { WValue } from "./holon";
import type { LogEntry } from "./server";
import { cut, moreSaid, SHOWN, shownText } from "./shown";
import { shown as historyShown } from "./cellChanges";

const MB = 1_000_000;
const big = (c: string): string => c.repeat(MB);
const text = (c: string): WValue => ({ type: "Text", value: big(c) });

// One run whose every value is a megabyte: what it took, read, did, answered, failed with, and the
// state it found.
const RUN: LogEntry = {
  seq: 7,
  session: 1,
  at_ms: 1_700_000_000_000,
  duration_ms: 2.5,
  kind: "request",
  route: "POST /echo",
  method: "POST",
  url: `/echo?${big("u")}`,
  status: 200,
  request: { type: "Record", value: [["body", text("q")]] },
  sourced: [["Clock", text("c")]],
  state_before: { cell: text("b") },
  outputs: [],
  performed: [{ capability: "StateWrite", payload: text("p") }],
  response_body: big("a"),
  error: big("e"),
  rounds: [{ exchanges: [{ path: [0], request: { type: "Record", value: [["method", { type: "Text", value: "GET" }], ["url", text("x")]] }, response: { type: "Record", value: [["status", { type: "Number", value: 200 }]] }, start_us: 1, end_us: 2 }] }],
  reads: [{ path: [1], request: text("r"), answer: text("s") }],
  events: { paid: text("v") },
  run_id: "r1",
};
// The same run again: two to compare.
const AGAIN: LogEntry = { ...RUN, seq: 8 };

vi.mock("./server", async (original) => ({
  ...(await original<typeof import("./server")>()),
  getRun: async () => ({ run: RUN, before: null, after: null, head: "" }),
  getDeployedDocument: async () => ({ nodes: [], edges: [], viewport: { x: 0, y: 0, zoom: 1 } }),
  getSummary: async () => ({ chain: { witness: null } }),
  getDeploymentState: async () => ({ cell: text("n") }),
  getChanges: async () => Promise.reject(new Error("not here")),
}));
vi.mock("./LogsPane", () => ({ LogsPane: () => null }));
vi.mock("./useFlowLog", () => ({ useFlowLog: () => ({ entries: [RUN, AGAIN], chain: { head: "", breaks: [] }, tallies: {}, error: "" }) }));
vi.mock("./HistoryPane", async (original) => ({
  ...(await original<typeof import("./HistoryPane")>()),
  useHistory: () => ({ events: [], versions: [], error: "", refresh: () => undefined }),
  useRestore: () => ({ restore: async () => undefined, busy: false, note: null, setNote: () => undefined, modal: null }),
}));

initSync({ module: readFileSync(join(process.cwd(), "wasm", "holon_wasm_bg.wasm")) });
const { RunDetail } = await import("./RunPage");
const { BottomPane, Inspector } = await import("./ViewPanes");
const { StateTab } = await import("./FlowState");
const { DialogProvider } = await import("./Dialog");

beforeAll(() => {
  (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
});

let container: HTMLDivElement | null = null;
let root: Root | null = null;
afterEach(() => {
  act(() => root?.unmount());
  container?.remove();
  container = null;
  root = null;
  localStorage.clear();
});

async function mount(el: ReactNode): Promise<HTMLDivElement> {
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
  await act(async () => root!.render(<DialogProvider>{el}</DialogProvider>));
  // Its reads answered.
  await act(async () => new Promise((r) => setTimeout(r, 0)));
  return container;
}

/** All a page holds of what it shows: its text, and its attributes (a tooltip holds text too). */
const held = () => document.body.innerHTML.length;
/** How many of its values it said were cut. */
const saidCut = () => (document.body.innerHTML.match(/… [\d.]+ (bytes|KiB|MiB|GiB) more/g) ?? []).length;
// The bound: a few thousand characters a value, never the megabytes.
const BOUND = 40 * SHOWN;

const NODES = [{ id: "n1", data: { name: "concat", body: { kind: "Primitive" }, params: [], inputs: [{ name: "a", ty: "Text" }], outputs: [{ name: "out", ty: "Text" }] } }] as never[];

describe("a run's values, wherever a whole run is shown", () => {
  it("are cut to their first SHOWN characters, and the rest is said as the console says it", () => {
    const s = big("z");
    expect(cut(s)).toEqual({ head: "z".repeat(SHOWN), rest: MB - SHOWN });
    expect(shownText(s)).toBe(`${"z".repeat(SHOWN)}${moreSaid(MB - SHOWN)}`);
    expect(moreSaid(MB - SHOWN)).toBe("… 973 KiB more");
    // Characters, as the console counts them: a character of two code units is one.
    const wide = "😀".repeat(SHOWN + 1);
    expect(cut(wide)).toEqual({ head: "😀".repeat(SHOWN), rest: 4 });
    expect(cut("short")).toEqual({ head: "short", rest: 0 });
    expect(historyShown(text("h")).length).toBeLessThan(SHOWN + 30);
  });

  it("on its page: In, Out, what it read and did outside, its error", async () => {
    await mount(<RunDetail slug="echo" seq={7} navigate={() => undefined} />);
    expect(document.body.textContent).toContain("Run #7");
    expect(held()).toBeLessThan(BOUND);
    expect(saidCut()).toBeGreaterThanOrEqual(9);
    // Each cut value opens whole (⤢, the value view).
    expect(document.body.querySelectorAll('button[title="view value"]').length).toBeGreaterThanOrEqual(9);
  });

  it("in view mode's Details, Timeline and Compare", async () => {
    const pane = (tab?: string) => (
      <BottomPane slug="echo" selected={RUN} onSelect={() => undefined} step={null} onStep={() => undefined} order={["n1"]} nodes={NODES} timings={new Map([["n1", { start_us: 0, end_us: 3 }]])} exchanges={[{ id: "n1", round: 0, request: RUN.rounds![0].exchanges[0].request, response: RUN.rounds![0].exchanges[0].response, start_us: 1, end_us: 2 }] as never} verdict={null} onPickNode={() => undefined} diagnosis={null} onShowNode={() => undefined} onFitToNodes={() => undefined} keys={false} key={tab} />
    );
    const c = await mount(pane());
    expect(held()).toBeLessThan(BOUND);
    expect(saidCut()).toBeGreaterThanOrEqual(8);
    const tab = (name: string) => [...c.querySelectorAll("button")].find((b) => b.textContent === name)!;
    await act(async () => tab("Timeline").click());
    expect(held()).toBeLessThan(BOUND);
    // Compare: the run beside its twin.
    const boxes = [...c.querySelectorAll<HTMLInputElement>('input[type="checkbox"]')];
    await act(async () => boxes[1].click());
    await act(async () => boxes[2].click());
    await act(async () => c.querySelector<HTMLButtonElement>('button[title="compare selected runs"]')!.click());
    await act(async () => new Promise((r) => setTimeout(r, 0)));
    expect(document.body.textContent).toContain("Compare runs");
    expect(held()).toBeLessThan(BOUND * 2);
    expect(saidCut()).toBeGreaterThanOrEqual(16);
  });

  it("in the Inspector: the state at a step, the full state, and a node's values", async () => {
    const run = { slug: "echo", run: RUN, step: null, order: ["n1"], stateAfter: { cell: text("w") }, changed: ["cell"], collections: [{ name: "items", root: null, items: [{ key: "k", before: text("i"), after: text("j") }], listed: [] }], trace: { inputs: [text("t")], outputs: [text("o")] }, timing: { start_us: 0, end_us: 3 }, inside: [{ label: "inner", outputs: [text("y")], us: 1 }] };
    const inspector = (tab: string) => <Inspector node={NODES[0]} unit={null} run={run as never} open onOpen={() => undefined} key={tab} />;
    const c = await mount(inspector("node"));
    expect(held()).toBeLessThan(BOUND);
    expect(saidCut()).toBeGreaterThanOrEqual(3);
    const tab = (start: string) => [...c.querySelectorAll("button")].find((b) => b.textContent?.startsWith(start))!;
    await act(async () => tab("State after").click());
    expect(held()).toBeLessThan(BOUND);
    expect(saidCut()).toBeGreaterThanOrEqual(3);
    await act(async () => c.querySelector<HTMLButtonElement>('button[title="view full state"]')!.click());
    expect(document.body.textContent).toContain("Full state");
    expect(held()).toBeLessThan(BOUND * 2);
    await act(async () => tab("Record").click());
    expect(held()).toBeLessThan(BOUND * 2);
  });

  it("in the flow's state", async () => {
    await mount(<StateTab slug="echo" version={1} onOpenRun={() => undefined} />);
    expect(document.body.textContent).toContain("cell");
    expect(held()).toBeLessThan(BOUND);
    expect(saidCut()).toBe(1);
  });
});
