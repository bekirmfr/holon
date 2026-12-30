import { readFileSync } from "node:fs";
import { join } from "node:path";
import { beforeAll, describe, it, expect } from "vitest";
import { Evaluator, initSync } from "../wasm/holon_wasm.js";
import { buildSample, samples } from "./samples";
import { tabFromDocument } from "./tabs";
import { bodyPosition, collectionsAtStep, diagnose, executionOrder, heldEffects, placedBy, fileLabel, hasPlaceholder, innerSteps, isCollectionCell, itemChanged, linesOf, nodeExchanges, nodeOutputs, nodeTimings, periodText, recordedReads, recordedResponses, replay, replayVerdict, verdictSays, runGroup, failureWire, fellBack, sameNodesRan, stateAtStep, whyNotRun, wireKey, type ReplayInput, type NodeTrace, type Replay, type ReplayNode, type VerdictRun, type Issue, type NodeTiming, type SkippedNote } from "./replay";
import { graphRun } from "./runRows";
import placedFixture from "./placed.fixture.json";
import skippedFixture from "./skipped.fixture.json";
import { asksHostPrimitives, choiceNext, primitiveCatalog, type WParam, type WValue } from "./holon";

// A run's route group is found by holon-author (the wasm package, loaded from disk).
beforeAll(() => {
  initSync({ module: readFileSync(join(process.cwd(), "wasm", "holon_wasm_bg.wasm")) });
});

const frozen = (name: string, value: string): WParam => ({ kind: "Frozen", name, value });
const num = (value: number): WValue => ({ type: "Number", value });
const list = (...value: WValue[]): WValue => ({ type: "List", value });

function n(id: string, name: string, ins: string[], outs: string[], params: WParam[] = [], kind = "Primitive"): ReplayNode {
  return {
    id,
    data: {
      name,
      body: { kind },
      params,
      inputs: ins.map((p) => ({ name: p, ty: "Any" })),
      outputs: outs.map((p) => ({ name: p, ty: "Any" })),
    },
  };
}
const wire = (source: string, sourceHandle: string, target: string, targetHandle: string) => ({
  source,
  sourceHandle,
  target,
  targetHandle,
});

// A fake evaluator: `append` appends, `count` counts list items, a request template echoes its
// input's "body", anything else passes its first input through.
function evalNode(node: ReplayNode, inputs: (WValue | null)[]): (WValue | null)[] {
  if (node.data.name === "append") {
    const [l, item] = inputs;
    return l?.type === "List" && item ? [list(...l.value, item)] : [null];
  }
  if (node.data.name === "count") return [inputs[0]?.type === "List" ? num(inputs[0].value.length) : null];
  if (node.data.name === "request") {
    const r = inputs[0];
    const body = r?.type === "Record" ? (r.value.find(([k]) => k === "body")?.[1] ?? null) : null;
    return [r, null, null, null, body, body];
  }
  return [inputs[0] ?? null];
}

const req = (method: string, path: string, id: string) =>
  n(id, "request", ["request"], ["request", "params", "query", "headers", "body", "json"], [frozen("method", method), frozen("path", path)], "Template");

describe("replay", () => {
  // POST /todos: request.json → append.item; store_read(todos) → append.list; append → store_write
  const nodes = [
    req("POST", "/todos", "r"),
    n("sr", "store_read", [], ["out"], [frozen("key", "todos")]),
    n("ap", "append", ["list", "item"], ["out"]),
    n("sw", "store_write", ["value"], ["out"], [frozen("key", "todos")]),
    // another route's group, not part of a POST /todos run
    req("GET", "/count", "r2"),
    n("c", "count", ["list"], ["out"]),
  ];
  const edges = [
    wire("ap", "out", "sw", "value"),
    wire("sr", "out", "ap", "list"),
    wire("r", "json", "ap", "item"),
    wire("r2", "request", "c", "list"),
  ];
  const entry: ReplayInput = {
    kind: "request",
    route: "POST /todos",
    request: { type: "Record", value: [["body", num(7)]] },
    sourced: [["Clock", num(1000)]],
    state_before: { todos: list(num(1), num(2)) },
  };

  it("replays only the route's group, in the order core runs it, from the recorded inputs", () => {
    const { order, traces } = replay(nodes, edges, entry, evalNode);
    // From the root (the write) back through what each node needs, its inputs in port order.
    expect(order).toEqual(["sr", "r", "ap", "sw"]);
    expect(traces.get("sr")?.outputs).toEqual([list(num(1), num(2))]);
    expect(traces.get("ap")?.inputs).toEqual([list(num(1), num(2)), num(7)]);
    expect(traces.get("sw")?.outputs).toEqual([list(num(1), num(2), num(7))]);
    expect(traces.has("c")).toBe(false);
  });

  it("sources the new file that started a run as its handle", () => {
    const handle: WValue = { type: "Record", value: [["name", { type: "Text", value: "a.csv" }]] };
    const run: ReplayInput = { kind: "file", route: null, request: null, sourced: [['FileArrival("drop")', handle]], state_before: {} };
    const { traces } = replay([n("f", "file_arrival", [], ["out"], [frozen("folder", "drop")]), n("g", "file_arrival", [], ["out"], [frozen("folder", "other")])], [], run, evalNode);
    expect(traces.get("f")?.outputs).toEqual([handle]);
    expect(traces.get("g")?.outputs).toEqual([null]);
  });

  it("reads ingress from whichever of several on file lines started the run", () => {
    const handle: WValue = { type: "Record", value: [["event", { type: "Text", value: "deleted" }], ["name", { type: "Text", value: "a.csv" }]] };
    const run: ReplayInput = { kind: "file", route: null, request: null, sourced: [['FileArrival("outbox")', handle]], state_before: {} };
    const lines = [
      n("i", "file_arrival", [], ["out"], [frozen("folder", "inbox")]),
      n("o", "file_arrival", [], ["out"], [frozen("folder", "outbox"), frozen("on", "deleted")]),
      n("c", "coalesce", ["a", "b"], ["out"]),
    ];
    const { traces } = replay(lines, [wire("i", "out", "c", "a"), wire("o", "out", "c", "b")], run, evalNode);
    expect(traces.get("c")?.outputs).toEqual([handle]);
  });

  it("sources clock and a missing state key, and finds no group for an unknown route", () => {
    const tick: ReplayInput = { kind: "tick", route: null, request: null, sourced: [["Clock", num(42)]], state_before: {} };
    const { traces } = replay(
      [n("k", "clock", [], ["out"]), n("s", "store_read", [], ["out"], [frozen("key", "nope")])],
      [],
      tick,
      evalNode,
    );
    expect(traces.get("k")?.outputs).toEqual([num(42)]);
    expect(traces.get("s")?.outputs).toEqual([null]);
    expect(runGroup(nodes, edges, { ...entry, route: "DELETE /x" })).toEqual([]);
  });

  it("runs a clock's tick over its every node's group, the tick the time it ticked", () => {
    const tick: ReplayInput = { kind: "tick", route: "every 2m", request: null, sourced: [["Clock", num(120)]], state_before: {} };
    const canvas = [
      n("e", "every", [], ["now"], [frozen("seconds", "120")], "Template"),
      n("w", "store_write", ["value", "trigger"], ["out"], [frozen("key", "at")]),
      n("o", "every", [], ["now"], [frozen("seconds", "2")], "Template"),
      n("x", "store_write", ["value", "trigger"], ["out"], [frozen("key", "other")]),
    ];
    const wires = [wire("e", "now", "w", "value"), wire("e", "now", "w", "trigger"), wire("o", "now", "x", "value"), wire("o", "now", "x", "trigger")];
    expect(runGroup(canvas, wires, tick)).toEqual(["e", "w"]);
    expect(runGroup(canvas, wires, { ...tick, route: "every 5s" })).toEqual([]);
    expect(replay(canvas, wires, tick, evalNode).traces.get("e")?.outputs).toEqual([num(120)]);
    expect([2, 120, 3600, 86_400, 90].map(periodText)).toEqual(["2s", "2m", "1h", "1d", "90s"]);
  });

  it("runs a file handler's run over its on_file node's group, the file its handle", () => {
    const handle: WValue = { type: "Record", value: [["name", { type: "Text", value: "a.csv" }]] } as unknown as WValue;
    const run: ReplayInput = { kind: "file", route: "on file drop deleted", request: null, sourced: [['FileArrival("drop")', handle]], state_before: {} };
    const canvas = [
      n("f", "on_file", [], ["file"], [frozen("folder", "drop"), frozen("on", "new"), frozen("matching", "")], "Template"),
      n("w", "store_write", ["value", "trigger"], ["out"], [frozen("key", "new")]),
      n("g", "on_file", [], ["file"], [frozen("folder", "drop"), frozen("on", "deleted"), frozen("matching", "")], "Template"),
      n("x", "store_write", ["value", "trigger"], ["out"], [frozen("key", "gone")]),
    ];
    const wires = [wire("f", "file", "w", "value"), wire("f", "file", "w", "trigger"), wire("g", "file", "x", "value"), wire("g", "file", "x", "trigger")];
    expect(runGroup(canvas, wires, run)).toEqual(["g", "x"]);
    expect(runGroup(canvas, wires, { ...run, route: "on file drop" })).toEqual(["f", "w"]);
    expect(runGroup(canvas, wires, { ...run, route: 'on file drop matching "*.csv"' })).toEqual([]);
    expect(replay(canvas, wires, run, evalNode).traces.get("g")?.outputs).toEqual([handle]);
    expect(fileLabel([frozen("folder", "in"), frozen("matching", "*.csv")])).toBe('on file in matching "*.csv"');
  });

  it("runs an action's run over its action node's group, fed what was sent", () => {
    const sent: WValue = { type: "Record", value: [["to", { type: "Number", value: 5 }]] } as unknown as WValue;
    const run: ReplayInput = { kind: "trigger", route: "action reset", request: sent, sourced: [], state_before: {} };
    const canvas = [
      n("a", "action", ["input"], ["input"], [frozen("name", "reset")], "Template"),
      n("w", "store_write", ["value", "trigger"], ["out"], [frozen("key", "ticks")]),
      n("b", "action", ["input"], ["input"], [frozen("name", "note")], "Template"),
      n("x", "store_write", ["value", "trigger"], ["out"], [frozen("key", "note")]),
    ];
    const wires = [wire("a", "input", "w", "value"), wire("a", "input", "w", "trigger"), wire("b", "input", "x", "value"), wire("b", "input", "x", "trigger")];
    expect(runGroup(canvas, wires, run)).toEqual(["a", "w"]);
    expect(runGroup(canvas, wires, { ...run, route: "action note" })).toEqual(["b", "x"]);
    expect(runGroup(canvas, wires, { ...run, route: "action nope" })).toEqual([]);
    expect(replay(canvas, wires, run, evalNode).traces.get("a")?.outputs).toEqual([sent]);
  });
});

describe("stateAtStep", () => {
  const nodes = [
    n("w1", "store_write", ["value"], ["out"], [frozen("key", "a")]),
    n("x", "count", ["list"], ["out"]),
    n("w2", "store_write", ["value"], ["out"], [frozen("key", "b")]),
  ];
  const effect = (key: string, payload: WValue): WValue => ({ type: "Effect", value: { sink: `store_write:${key}`, payload } });
  const run = {
    order: ["w1", "x", "w2"],
    traces: new Map([
      ["w1", { inputs: [], outputs: [effect("a", num(2))] }],
      ["x", { inputs: [], outputs: [num(0)] }],
      ["w2", { inputs: [], outputs: [effect("b", num(9))] }],
    ]),
  };
  const before = { a: num(1), b: num(9) };

  it("applies the writes reached so far and names the keys that changed", () => {
    expect(stateAtStep(before, run, nodes, 0)).toEqual({ after: { a: num(2), b: num(9) }, changed: ["a"] });
    // b is rewritten with the value it already had: not a change
    expect(stateAtStep(before, run, nodes, null)).toEqual({ after: { a: num(2), b: num(9) }, changed: ["a"] });
    expect(stateAtStep({}, run, nodes, null).changed).toEqual(["a", "b"]);
  });
});

describe("nodeTimings", () => {
  const trace = { "POST /todos": ["r", "sw", "ap"], "*": ["k"] };
  it("maps a request's [0, k] steps and a whole flow's [k] steps to canvas nodes", () => {
    const req = {
      kind: "request",
      route: "POST /todos",
      timeline: [
        { path: [0], start_us: 0, end_us: 30 },
        { path: [0, 2], start_us: 10, end_us: 12 },
        { path: [0, 0], start_us: 1, end_us: 3 },
        { path: [0, 2, 1], start_us: 10, end_us: 11 },
      ],
    };
    expect([...nodeTimings(req, trace)]).toEqual([
      ["ap", { start_us: 10, end_us: 12 }],
      ["r", { start_us: 1, end_us: 3 }],
    ]);
    const tick = { kind: "tick", route: null, timeline: [{ path: [0], start_us: 0, end_us: 5 }] };
    expect([...nodeTimings(tick, trace)]).toEqual([["k", { start_us: 0, end_us: 5 }]]);
    expect(nodeTimings(req, undefined).size).toBe(0);
  });
});

describe("outbound requests in a recorded run", () => {
  const trace = { "GET /proxy": ["r", "h", "x"], "*": ["h2"] };
  const rec = (status: number): WValue => ({ type: "Record", value: [["status", num(status)]] });
  const exchange = (path: number[], status: number) => ({ path, request: rec(0), response: rec(status), start_us: 5, end_us: 9 });

  it("places each round's exchanges on their nodes, and replays with the last answer", () => {
    const entry = {
      kind: "request",
      route: "GET /proxy",
      rounds: [{ exchanges: [exchange([0, 1], 503)] }, { exchanges: [exchange([0, 1], 200), exchange([7], 1)] }],
    };
    const xs = nodeExchanges(entry, trace);
    expect(xs.map((x) => [x.id, x.round])).toEqual([["h", 0], ["h", 1]]);
    expect(recordedResponses(xs).get("h")).toEqual(rec(200));

    // replay answers the http_request node from the record; nothing else changes.
    const nodes = [n("h", "http_request", ["path", "headers", "body"], ["response"])];
    const { traces } = replay(nodes, [], { kind: "tick", route: null, request: null, sourced: [], state_before: {} }, evalNode, recordedResponses(xs));
    expect(traces.get("h")?.outputs).toEqual([rec(200)]);
    const unanswered = replay(nodes, [], { kind: "tick", route: null, request: null, sourced: [], state_before: {} }, evalNode);
    expect(unanswered.traces.get("h")?.outputs).toEqual([null]);
  });

  it("times a run by its final round", () => {
    const entry = {
      kind: "tick",
      route: null,
      timeline: [
        { path: [0], start_us: 0, end_us: 1, round: 0 },
        { path: [0], start_us: 50, end_us: 52, round: 1 },
      ],
    };
    expect(nodeTimings(entry, trace).get("h2")).toEqual({ start_us: 50, end_us: 52 });
  });
});

describe("inside a holon", () => {
  it("finds the steps one level inside a canvas node, from the final round, in the order they started", () => {
    const trace = { "POST /x": ["req", "h", "res"] };
    const timeline = [
      { path: [0, 1, 1], start_us: 5, end_us: 6, round: 0, outputs: [num(9)] },
      { path: [0, 1, 1], start_us: 15, end_us: 16, round: 1, outputs: [num(2)] },
      { path: [0, 1, 0], start_us: 10, end_us: 12, round: 1, outputs: [num(1)] },
      { path: [0, 1], start_us: 9, end_us: 20, round: 1, outputs: [num(3)] },
      { path: [0, 2, 0], start_us: 21, end_us: 22, round: 1 },
    ];
    const entry = { kind: "request", route: "POST /x", timeline };
    expect(innerSteps(entry, trace, "h")).toEqual([
      { child: 0, outputs: [num(1)], start_us: 10, end_us: 12 },
      { child: 1, outputs: [num(2)], start_us: 15, end_us: 16 },
    ]);
    expect(innerSteps(entry, trace, "res")).toEqual([{ child: 0, outputs: null, start_us: 21, end_us: 22 }]);
    expect(innerSteps(entry, trace, "missing")).toEqual([]);
    // A whole-flow unit's nodes sit one level higher.
    expect(innerSteps({ kind: "tick", route: null, timeline: [{ path: [1, 0], start_us: 0, end_us: 1, outputs: [num(4)] }] }, { "*": ["a", "h"] }, "h")).toEqual([
      { child: 0, outputs: [num(4)], start_us: 0, end_us: 1 },
    ]);
  });
});

describe("secrets in a replay", () => {
  // Each kind of mark the log writes in place of a value it never holds, as it reads in a run's
  // record: a node fed one is the run's own record, not computed again from the mark.
  it.each([
    ["a secret's", "Bearer ‹secret:api_key v3 #a1b2c3d4›"],
    ["a token's", "‹token:answer access_token #a1b2c3d4›"],
    ["a value computed from a secret", "Basic ‹derived #7c1e9a02›"],
    ["a file kept by hash", "‹file:inbox/big.csv, 5104 bytes, kept by hash›"],
    ["a value its flow never keeps", '{"amount":1737,"cvc":"‹never_keep:cvc›"}'],
  ])("know %s mark for a placeholder", (_what, text) => {
    const v: WValue = { type: "Text", value: text };
    expect(hasPlaceholder(v)).toBe(true);
    expect(hasPlaceholder({ type: "Record", value: [["deep", list(v)]] })).toBe(true);
    expect(hasPlaceholder({ type: "Text", value: text.replace("‹", "") })).toBe(false);
  });

  it("stand in as a placeholder: the editor never has the value", () => {
    const nodes = [n("s", "secret", [], ["out"], [frozen("name", "api_key")])];
    const { traces } = replay(nodes, [], { kind: "tick", route: null, request: null, sourced: [], state_before: {} }, evalNode);
    expect(traces.get("s")?.outputs).toEqual([{ type: "Text", value: "‹secret:api_key›" }]);
  });

  it("carry the version and fingerprint the run's entry names, as the log's marks do", () => {
    const nodes = [n("s", "secret", [], ["out"], [frozen("name", "api_key")])];
    const entry = { kind: "tick", route: null, request: null, sourced: [], state_before: {}, secrets: { api_key: "v3 #a1b2c3d4" } };
    const { traces } = replay(nodes, [], entry, evalNode);
    expect(traces.get("s")?.outputs).toEqual([{ type: "Text", value: "‹secret:api_key v3 #a1b2c3d4›" }]);
  });

  it("feed a node the run's own recorded outputs, so what follows replays true", () => {
    // secret → verify (computes with it) → count: a signature check, then what depends on it.
    // Recomputed from the placeholder, verify would be wrong; the log says what it produced.
    const nodes = [n("s", "secret", [], ["out"], [frozen("name", "key")]), n("v", "verify", ["key"], ["ok"]), n("c", "count", ["l"], ["out"])];
    const edges = [wire("s", "out", "v", "key"), wire("v", "ok", "c", "l")];
    const entry = { kind: "tick", route: null, request: null, sourced: [], state_before: {} };
    const ran = list(num(1), num(2));
    const { traces } = replay(nodes, edges, entry, evalNode, new Map(), new Map([["v", [ran]]]));
    expect(traces.get("v")).toMatchObject({ outputs: [ran], recorded: true });
    expect(traces.get("c")?.outputs).toEqual([num(2)]);
    expect(traces.get("c")?.recorded).toBeUndefined();

    // Without a record (an older log): recomputed, and flagged as such.
    const guessed = replay(nodes, edges, entry, evalNode).traces;
    expect(guessed.get("v")).toMatchObject({ placeholder: true });
  });

  it("count the writes a holon puts out as the run's own", () => {
    const effect = (sink: string, payload: WValue): WValue => ({ type: "Effect", value: { sink, payload } }) as WValue;
    const nodes = [n("h", "remember", [], ["saved", "put"], [], "Composite")];
    const ran = [effect("store_write:last", { type: "Text", value: "hi" }), effect("collection_put:seen", { type: "Record", value: [["key", { type: "Text", value: "hi" }], ["value", num(3)]] })];
    const run = replay(nodes, [], { kind: "tick", route: null, request: null, sourced: [], state_before: {} }, evalNode, new Map(), new Map([["h", ran]]), [], () => true);
    expect(stateAtStep({}, run, nodes, null)).toEqual({ after: { last: { type: "Text", value: "hi" } }, changed: ["last"] });
    const [seen] = collectionsAtStep({ state_before: {} }, run, nodes, null);
    expect(seen.items).toEqual([{ key: "hi", after: num(3), read: false }]);
  });

  it("replay a holon that reads from outside from what the run recorded", () => {
    // A placed composite holding a clock and a secret: recomputed offline it would produce nothing.
    const nodes = [n("h", "remember", ["text"], ["sig"], [], "Composite"), n("c", "count", ["l"], ["out"])];
    const edges = [wire("h", "sig", "c", "l")];
    const entry = { kind: "tick", route: null, request: null, sourced: [], state_before: {} };
    const ran = list(num(7));
    const outside = (node: ReplayNode) => node.id === "h";
    const { traces } = replay(nodes, edges, entry, evalNode, new Map(), new Map([["h", [ran]]]), [], outside);
    expect(traces.get("h")).toMatchObject({ outputs: [ran], recorded: true });
    expect(traces.get("c")?.outputs).toEqual([num(1)]);
    // A holon that only computes is recomputed as before.
    const pure = replay(nodes, edges, entry, evalNode, new Map(), new Map([["h", [ran]]])).traces;
    expect(pure.get("h")?.recorded).toBeUndefined();
  });

  it("find the run's recorded outputs by canvas node, from its final round", () => {
    const trace = { "*": ["a", "b"] };
    const timeline = [
      { path: [0], start_us: 0, end_us: 1, round: 0, outputs: [num(1)] },
      { path: [0], start_us: 5, end_us: 6, round: 1, outputs: [num(2)] },
      { path: [1], start_us: 6, end_us: 7, round: 1 },
    ];
    const got = nodeOutputs({ kind: "tick", route: null, timeline }, trace);
    expect(got.get("a")).toEqual([num(2)]);
    expect(got.has("b")).toBe(false);
  });
});

describe("absent, across the choice bridge", () => {
  // Absent is null in the editor, as in core (None) and a run's log (JSON null), never undefined:
  // a replayed node whose output was undefined read as differing from the log's null. Every leaf,
  // with every pattern of absent and present inputs, to three: what a choice leaf decides is a
  // value or null.
  it("decides a value or null, for every leaf and every pattern of inputs", () => {
    const one: WValue = { type: "Boolean", value: true };
    let decided = 0;
    for (const unit of primitiveCatalog()) {
      if (unit.body.kind !== "Primitive") continue;
      for (let size = 0; size <= 3; size++) {
        for (let mask = 0; mask < 1 << size; mask++) {
          const seen = Array.from({ length: size }, (_, i) => (mask & (1 << i) ? one : null));
          const choice = choiceNext(unit.body.name, seen);
          if (choice && "done" in choice) {
            decided++;
            expect(choice.done, `${unit.body.name} ${JSON.stringify(seen)}`).not.toBeUndefined();
          }
        }
      }
    }
    expect(decided).toBeGreaterThan(0);
  });
});

describe("a replay's verdict", () => {
  // A table over every kind of run, answered or waiting, the replay agreeing or not: the verdict
  // reads the answer only when there is one, and otherwise what each node the run ran gave.
  const num = (value: number): WValue => ({ type: "Number", value });
  const answer: WValue = { type: "Record", value: [["status", num(200)]] };
  const notFound: WValue = { type: "Record", value: [["status", num(404)]] };
  const nodes = [n("a", "add", [], ["out"]), n("r", "respond", ["value"], ["out"], [], "Template")];
  // The replay: `a` gives `got`, and the respond answers `said` (null: it never got there).
  const replayed = (got: number, said: WValue | null): Pick<Replay, "order" | "traces"> => ({
    order: said === null ? ["a"] : ["a", "r"],
    traces: new Map<string, NodeTrace>([["a", { inputs: [], outputs: [num(got)] }], ...(said === null ? [] : [["r", { inputs: [], outputs: [said] }] as [string, NodeTrace]])]),
  });
  const logged = new Map<string, (WValue | null)[]>([["a", [num(1)]]]);
  const cases: [string, VerdictRun, ReturnType<typeof replayed>, boolean | null][] = [
    ["a request answered the same", { kind: "request", route: "GET /x", outputs: [answer] }, replayed(1, answer), true],
    ["a request answered differently", { kind: "request", route: "GET /x", outputs: [answer] }, replayed(1, notFound), false],
    ["an action answered the same", { kind: "trigger", route: "action pay", outputs: [answer] }, replayed(1, answer), true],
    ["an action waiting, its nodes the same, the respond past the wait falling back", { kind: "trigger", route: "action pay", outputs: [null, null], parked: ["pay"] }, replayed(1, notFound), true],
    ["an action waiting, a node different", { kind: "trigger", route: "action pay", outputs: [null, null], parked: ["pay"] }, replayed(2, notFound), false],
    ["a request waiting, its nodes the same", { kind: "request", route: "POST /x", outputs: [null], parked: ["ok"] }, replayed(1, notFound), true],
    ["a tick, its nodes the same", { kind: "tick", route: "every 1m", outputs: [] }, replayed(1, null), true],
    ["a tick, a node different", { kind: "tick", route: "every 1m", outputs: [] }, replayed(2, null), false],
    ["an action that only writes", { kind: "trigger", route: "action note", outputs: [] }, replayed(1, null), true],
    ["a file run", { kind: "file", route: "file inbox", outputs: [] }, replayed(1, null), true],
  ];
  it.each(cases)("%s", (_, entry, run, want) => {
    expect(replayVerdict(entry, run, nodes, logged, null)).toBe(want);
  });
  it("differs whenever it ran other nodes than the run did, whatever it answered", () => {
    for (const [, entry, run] of cases) expect(replayVerdict(entry, run, nodes, logged, false)).toBe(false);
  });
  // Every kind of run the server logs (placed.fixture.json, from its test of a run of each), one
  // that only writes: judged by what each node gave, never "nothing tells" for its kind; nothing
  // tells only when the record holds no node the replay ran (R159).
  it.each(placedFixture.runs.map((r) => [r.kind, r.route] as const))("a %s run that only writes is judged by its nodes", (kind, route) => {
    const entry: VerdictRun = { kind, route, outputs: [] };
    expect(replayVerdict(entry, replayed(1, null), nodes, logged, null)).toBe(true);
    expect(replayVerdict(entry, replayed(2, null), nodes, logged, null)).toBe(false);
    expect(replayVerdict(entry, replayed(1, null), nodes, new Map(), null)).toBe(null);
  });
  // The Record tab, without a verdict, says which of its two reasons it is: it said "the canvas does
  // not show the version of the flow that ran" for a run whose record held nothing to compare, on
  // the canvas shown.
  it("says, when there is none, why: another version's canvas, or nothing to compare", () => {
    expect(verdictSays(null, true)).toBe("not checked: the canvas does not show the version of the flow that ran");
    expect(verdictSays(null, false)).toBe("not checked: its record holds nothing to compare the replay with");
    expect(verdictSays(true, false)).toBe("✓ the run gives what its record says");
    expect(verdictSays(false, false)).toBe("✗ the run gives something other than its record says");
  });
});

describe("what a run asked the host, in a replay", () => {
  // Every leaf that asks the host (core's ASKS_HOST: calls, collection, file and database reads)
  // replays with the answer the run recorded, never one computed here: a list kept by hand once
  // lacked the database reads, and a route that read a table replayed as though it found nothing.
  // A waiting point and its token have their own sources (the logged event, a redacted token).
  const own = new Set(["await", "approval", "resume_token"]);
  it("answers each with what the run recorded, whatever leaf it is", () => {
    const leaves = [...asksHostPrimitives()].filter((leaf) => !own.has(leaf));
    expect(leaves).toEqual(expect.arrayContaining(["http_request", "collection_get", "file_read", "db_query", "db_one", "db_find", "db_find_one"]));
    for (const leaf of leaves) {
      const answer: WValue = list({ type: "Record", value: [["leaf", { type: "Text", value: leaf }]] });
      const nodes = [n("x", leaf, [], ["out"])];
      // Evaluated here, a leaf that asks the host gives nothing: the record must answer it.
      const { traces } = replay(nodes, [], { kind: "tick", route: null, request: null, sourced: [], state_before: {} }, (node) => node.data.outputs.map(() => null), new Map([["x", answer]]));
      expect(traces.get("x")?.outputs, leaf).toEqual([answer]);
    }
  });
});

describe("collection reads in a replay", () => {
  it("are answered from the run's record, by node, as it found the collection", () => {
    const nodes = [n("g", "collection_get", ["key"], ["out"], [frozen("collection", "notes")]), n("l", "collection_list", ["prefix", "after"], ["out"], [frozen("collection", "notes")])];
    const note: WValue = { type: "Record", value: [["text", { type: "Text", value: "buy milk" }]] };
    const entry = {
      kind: "tick",
      route: null,
      reads: [
        { path: [0], request: num(0), answer: note },
        { path: [1], request: num(0), answer: null },
      ],
    };
    const reads = recordedReads(entry, { "*": ["g", "l"] });
    expect(reads.get("g")).toEqual(note);
    expect(reads.has("l")).toBe(false);
    const { traces } = replay(nodes, [], { kind: "tick", route: null, request: null, sourced: [], state_before: {} }, evalNode, reads);
    expect(traces.get("g")?.outputs).toEqual([note]);
    expect(traces.get("l")?.outputs).toEqual([null]);
  });

  it("answer a file the log keeps by hash with a placeholder naming it, as a secret's", () => {
    const nodes = [n("f", "file_read", ["name"], ["out"], [frozen("folder", "inbox")]), n("s", "file_read", ["name"], ["out"], [frozen("folder", "inbox")])];
    const request = (file: string): WValue => ({ type: "Record", value: [["folder", { type: "Text", value: "inbox" }], ["read", { type: "Text", value: file }]] });
    const small: WValue = { type: "Text", value: "a,b\n1,2\n" };
    const entry = {
      kind: "tick",
      route: null,
      reads: [
        { path: [0], request: request("big.csv"), answer: null, file: { hash: "ab".repeat(32), size: 5104 } },
        { path: [1], request: request("small.csv"), answer: small, file: { hash: "cd".repeat(32), size: 8 } },
      ],
    };
    const reads = recordedReads(entry, { "*": ["f", "s"] });
    const kept = reads.get("f")!;
    expect(kept).toEqual({ type: "Text", value: "‹file:inbox/big.csv, 5104 bytes, kept by hash›" });
    expect(hasPlaceholder(kept)).toBe(true);
    expect(reads.get("s")).toEqual(small);
    const { traces } = replay(nodes, [], { kind: "tick", route: null, request: null, sourced: [], state_before: {} }, evalNode, reads);
    expect(traces.get("s")?.outputs).toEqual([small]);
  });

  it("answer part of a file with the text its range keeps: a slice whole, lines split as the server splits them", () => {
    const txt = (value: string): WValue => ({ type: "Text", value });
    const ask = (kind: string, name: string): WValue => ({ type: "Record", value: [["folder", txt("logs")], [kind, { type: "Record", value: [["name", txt(name)]] }]] });
    const file = (start: number, end: number, text?: string) => ({ hash: "ab".repeat(32), size: 9000, range: { start, end, ...(text === undefined ? {} : { text }) } });
    const entry = {
      kind: "tick",
      route: null,
      reads: [
        { path: [0], request: ask("lines", "app.log"), answer: null, file: file(8980, 9000, "x\r\ny\nlast") },
        { path: [1], request: ask("slice", "app.log"), answer: null, file: file(0, 5, "line ") },
        { path: [2], request: ask("lines", "big.log"), answer: null, file: file(0, 8000) },
      ],
    };
    const reads = recordedReads(entry, { "*": ["l", "s", "k"] });
    expect(reads.get("l")).toEqual({ type: "List", value: [txt("x"), txt("y"), txt("last")] });
    expect(reads.get("s")).toEqual(txt("line "));
    expect(reads.get("k")).toEqual(txt("‹file:logs/big.log, bytes 0..8000, kept by hash›"));
    expect(linesOf("a\nb\n")).toEqual(["a", "b"]);
    expect(linesOf("")).toEqual([]);
  });
});

describe("collections as a run saw and changed them", () => {
  const txt = (value: string): WValue => ({ type: "Text", value });
  const rec = (...fields: [string, WValue][]): WValue => ({ type: "Record", value: fields });
  const root = "8ec0".padEnd(64, "0");
  const entry = {
    state_before: { "#collection:likes": txt(root), count: num(1) },
    reads: [
      { request: rec(["collection", txt("likes")], ["get", txt("1")]), answer: num(49) },
      { request: rec(["collection", txt("likes")], ["list", rec(["limit", num(100)], ["prefix", txt("")])]), answer: rec(["1", num(49)], ["2", num(2)]) },
    ],
  };
  const put = (key: string, value: WValue): WValue => ({ type: "Effect", value: { sink: "collection_put:likes", payload: rec(["key", txt(key)], ["value", value]) } });
  const nodes = [n("p", "collection_put", ["key", "value"], ["out"], [frozen("collection", "likes")]), n("d", "collection_delete", ["key"], ["out"], [frozen("collection", "likes")])];
  const run = {
    order: ["p", "d"],
    traces: new Map([
      ["p", { inputs: [], outputs: [put("1", num(50))] }],
      ["d", { inputs: [], outputs: [{ type: "Effect", value: { sink: "collection_delete:likes", payload: txt("7") } } as WValue] }],
    ]),
  };

  it("shows the items it read, what it wrote over them, and its listings, by collection", () => {
    const [likes] = collectionsAtStep(entry, run, nodes, null);
    expect(likes.name).toBe("likes");
    expect(likes.root).toBe(root);
    expect(likes.items).toEqual([
      { key: "1", before: num(49), after: num(50), read: true },
      { key: "7", after: null, read: false },
    ]);
    expect(likes.listed).toEqual([{ prefix: "", after: null, count: 2 }]);
    expect(likes.items.filter(itemChanged).map((i) => i.key)).toEqual(["1", "7"]);
    expect(isCollectionCell("#collection:likes") && !isCollectionCell("count")).toBe(true);
  });

  it("follows the step-through: before the put, nothing is written yet", () => {
    const [likes] = collectionsAtStep(entry, { ...run, order: ["p", "d"] }, nodes, -1);
    expect(likes.items).toEqual([{ key: "1", before: num(49), read: true }]);
    expect(likes.items.some(itemChanged)).toBe(false);
  });
});

describe("choices", () => {
  // GET /p: `respond (http.get(req.body) when req.json) ?? fallback`, the shape `if` lowers to.
  const nodes = [
    req("GET", "/p", "r"),
    n("h", "http_request", ["path", "headers", "body"], ["response"]),
    n("g", "guard", ["cond", "value"], ["out"]),
    n("k", "store_read", [], ["out"], [frozen("key", "fallback")]),
    n("co", "coalesce", ["a", "b"], ["out"]),
    n("resp", "respond", ["value"], ["response"], [], "Template"),
  ];
  const edges = [
    wire("r", "body", "h", "path"),
    wire("r", "json", "g", "cond"),
    wire("h", "response", "g", "value"),
    wire("g", "out", "co", "a"),
    wire("k", "out", "co", "b"),
    wire("co", "out", "resp", "value"),
  ];
  const entry = (go: boolean): ReplayInput => ({
    kind: "request",
    route: "GET /p",
    request: { type: "Record", value: [["body", { type: "Boolean", value: go }]] },
    sourced: [],
    state_before: { fallback: num(0) },
  });
  const group = nodes.map((x) => x.id);

  it("doesn't run a branch the guard didn't take, and names the guard", () => {
    const run = replay(nodes, edges, entry(false), evalNode, new Map([["h", num(5)]]));
    expect(run.order).toEqual(["r", "g", "k", "co", "resp"]);
    expect(run.traces.has("h")).toBe(false);
    expect(run.notRun).toEqual(new Map([["h", "g"]]));
    expect(whyNotRun(nodes, run.notRun.get("h")!)).toBe("not run: the guard after it didn't take this branch");
    expect(run.traces.get("resp")?.outputs).toEqual([num(0)]);
  });

  it("runs nothing that waits on a waiting point the run is parked at, and says it waits", () => {
    // POST /pay: request → await "paid" → a read of what was paid → a write. Parked at "paid",
    // nothing delivered: the wait is reached and says "not yet", and the read and the write wait
    // (core's pending). Read as nothing, the read failed and the write ran on.
    const waits = [
      req("POST", "/pay", "pr"),
      n("w", "await", ["trigger"], ["out"], [frozen("name", "paid")]),
      n("f", "field", ["record"], ["out"], [frozen("name", "method")]),
      n("sw", "store_write", ["value"], ["out"], [frozen("key", "method")]),
    ];
    const wires = [wire("pr", "request", "w", "trigger"), wire("w", "out", "f", "record"), wire("f", "out", "sw", "value")];
    const parked: ReplayInput = { kind: "request", route: "POST /pay", request: { type: "Record", value: [] }, sourced: [], state_before: {}, parked: ["paid"] };
    const run = replay(waits, wires, parked, evalNode);
    expect(run.order).toEqual(["pr", "w"]);
    expect(run.waiting).toEqual(new Set(["f", "sw"]));
    expect([...run.notRun.keys()].sort()).toEqual(["f", "sw"]);
    expect(whyNotRun(waits, run.notRun.get("f")!, run.held?.get("f"), run.waiting?.has("f"))).toBe("not run yet: the run waits before it");
    // Delivered, the wait gives what came and what follows it runs.
    const paid: WValue = { type: "Record", value: [["method", { type: "Text", value: "card" }]] };
    const resumed = replay(waits, wires, { ...parked, events: { paid } }, evalNode);
    expect(resumed.order).toEqual(["pr", "w", "f", "sw"]);
    expect(resumed.waiting).toEqual(new Set());
  });

  it("doesn't run the fallback once the coalesce has a value", () => {
    const run = replay(nodes, edges, entry(true), evalNode, new Map([["h", num(5)]]));
    expect(run.order).toEqual(["r", "h", "g", "co", "resp"]);
    expect(run.notRun).toEqual(new Map([["k", "co"]]));
    expect(whyNotRun(nodes, "co")).toBe("not run: the coalesce after it already had a value");
    expect(run.traces.get("resp")?.outputs).toEqual([num(5)]);
  });

  it("leaves a branch not taken out of the diagnosis", () => {
    // Without a fallback, the guard's false condition is where the answer went missing; the
    // request it skipped neither failed nor starved.
    const bare = nodes.filter((x) => x.id !== "k" && x.id !== "co");
    const wires = [...edges.filter((w) => w.target !== "co" && w.source !== "co"), wire("g", "out", "resp", "value")];
    const run = replay(bare, wires, entry(false), evalNode);
    const d = diagnose(bare, wires, { status: 404, error: null }, run)!;
    expect(d.origins).toEqual(["g"]);
    expect(d.issues.has("h")).toBe(false);
  });

  it("checks the nodes it ran against the run's timeline, where the timeline can tell", () => {
    const run = replay(nodes, edges, entry(false), evalNode);
    const at = (ids: string[]) => new Map(ids.map((id) => [id, {}]));
    expect(sameNodesRan(group, run, at(["r", "g", "k", "co", "resp"]), false)).toBe(true);
    expect(sameNodesRan(group, run, at(["r", "h", "g", "co", "resp"]), false)).toBe(false);
    // Logged before choices were lazy: every node is in the timeline, taken or not.
    expect(sameNodesRan(group, run, at(group), false)).toBe(null);
    expect(sameNodesRan(group, run, new Map(), false)).toBe(null);
    expect(sameNodesRan(group, run, at(["r"]), true)).toBe(null);
  });
});

describe("execution order", () => {
  it("steps through the nodes as the run evaluated them, where that's known", () => {
    const nodes = [n("a", "x", [], ["out"]), n("b", "x", [], ["out"]), n("c", "x", ["in"], ["out"])];
    const edges = [wire("a", "out", "c", "in")];
    const tick = { kind: "tick", route: null, request: null, sourced: [], state_before: {} };
    // Roots (b, c) in canvas order, each after what it needs.
    expect(replay(nodes, edges, tick, evalNode).order).toEqual(["b", "a", "c"]);
    const timings = new Map([["b", { start_us: 1, end_us: 2 }], ["a", { start_us: 3, end_us: 4 }], ["c", { start_us: 5, end_us: 6 }]]);
    expect(executionOrder(timings)).toEqual(["b", "a", "c"]);
    expect(replay(nodes, edges, tick, evalNode, new Map(), new Map(), executionOrder(timings)).order).toEqual(["b", "a", "c"]);
    // The roots in the run's order; an order that breaks a dependency can't be followed past it:
    // c still waits for a.
    expect(replay(nodes, edges, tick, evalNode, new Map(), new Map(), ["c", "b", "a"]).order).toEqual(["a", "c", "b"]);
  });
});

describe("a request no route matched", () => {
  // The server answers 404, "no route for this path", and runs none of the flow: on every
  // sample, such a run's nodes are none of the canvas's, so nothing is replayed and nothing is
  // diagnosed (it was the whole canvas, every node starved behind a request with no record). A
  // canvas with no route to match still runs as a whole.
  const noRoute = { kind: "request", route: null, request: null, sourced: [], state_before: {} } satisfies ReplayInput;
  it("runs none of a canvas that has routes, on every sample", () => {
    let withRoutes = 0;
    for (const sample of samples()) {
      const ev = new Evaluator();
      const { nodes, edges } = tabFromDocument(sample.name, buildSample(sample, ev), false, ev);
      const routes = nodes.some((x) => x.data.name === "request" && x.data.body.kind === "Template");
      const group = runGroup(nodes, edges, noRoute);
      if (!routes) {
        expect(group, sample.name).toHaveLength(nodes.length);
        continue;
      }
      withRoutes++;
      expect(group, sample.name).toEqual([]);
      const run = replay(nodes, edges, noRoute, (x) => x.data.outputs.map(() => null));
      expect(run.order, sample.name).toEqual([]);
      expect(diagnose(nodes, edges, { status: 404, error: null }, run)?.issues.size ?? 0, sample.name).toBe(0);
      ev.free();
    }
    expect(withRoutes).toBeGreaterThan(0);
    // Every sample is built here, so its time grows with each one added: a limit that fits a single case doesn't fit it on a busy machine.
  }, 30_000);
});

describe("why a run failed", () => {
  const txt = (value: string): WValue => ({ type: "Text", value });
  const rec = (...fields: [string, WValue][]): WValue => ({ type: "Record", value: fields });
  // A store read → field "kind" → respond, which answers 400 when its body never arrives.
  const nodes = [
    n("read", "store_read", [], ["out"], [frozen("key", "event")]),
    n("kind", "field", ["record"], ["out"], [frozen("name", "kind")]),
    n("res", "respond", ["body"], ["response"], [frozen("status", "200"), frozen("missing", "400")], "Template"),
  ];
  const edges = [wire("read", "out", "kind", "record"), wire("kind", "out", "res", "body")];
  const evaluate = (node: ReplayNode, inputs: (WValue | null)[]): (WValue | null)[] => {
    if (node.data.name === "field") {
      const [r] = inputs;
      const name = node.data.params.find((p) => p.name === "name");
      const want = name?.kind === "Frozen" ? name.value : "";
      return [r?.type === "Record" ? (r.value.find(([k]) => k === want)?.[1] ?? null) : null];
    }
    if (node.data.name === "respond") return [inputs[0] ?? rec(["status", num(400)])];
    return evalNode(node, inputs);
  };
  const run = (event: WValue) =>
    replay(nodes, edges, { kind: "tick", route: null, request: null, sourced: [], state_before: { event } }, evaluate);

  it("finds the node that got its inputs and produced nothing, says why, and marks the way to the answer", () => {
    const d = diagnose(nodes, edges, { status: 400, error: null }, run(rec(["id", txt("evt_1")], ["type", txt("paid")])))!;
    expect(d.summary).toBe("answered 400");
    expect(d.origins).toEqual(["kind"]);
    expect(d.issues.get("kind")).toEqual({ role: "origin", reason: 'no field "kind" (it has id, type)' });
    expect(d.issues.get("res")).toEqual({ role: "starved", reason: "fell back: body (from field) never arrived" });
    expect(d.issues.has("read")).toBe(false);
    expect([...d.path]).toEqual([wireKey(edges[1])]);
  });

  it("says a starved node didn't run, even when the evaluator hands back undefined for absent", () => {
    // The wasm bridge returns an absent output as undefined; that must still read as absent.
    const chain = [...nodes.slice(0, 2), n("next", "field", ["record"], ["out"], [frozen("name", "x")])];
    const wires = [edges[0], wire("kind", "out", "next", "record")];
    const undefinedForAbsent = (node: ReplayNode, inputs: (WValue | null)[]) =>
      evaluate(node, inputs).map((o) => (o === null ? (undefined as unknown as null) : o));
    const r = replay(chain, wires, { kind: "tick", route: null, request: null, sourced: [], state_before: { event: rec(["id", txt("e")]) } }, undefinedForAbsent);
    expect(r.traces.get("next")?.outputs).toEqual([null]);
    expect(diagnose(chain, wires, { status: 400, error: null }, r)!.issues.get("next")).toEqual({
      role: "starved",
      reason: "didn't run: record (from field) never arrived",
    });
  });

  it("draws as the failure only the wires out of where it started; past them, nothing ran", () => {
    // read → field (no "kind": the origin) → field → respond (falls back): the field after it
    // never ran, and the wire into the answer carried nothing; neither is drawn as the failure.
    const chain = [...nodes.slice(0, 2), n("next", "field", ["record"], ["out"], [frozen("name", "x")]), nodes[2]];
    const wires = [edges[0], wire("kind", "out", "next", "record"), wire("next", "out", "res", "body")];
    const r = replay(chain, wires, { kind: "tick", route: null, request: null, sourced: [], state_before: { event: rec(["id", txt("e")]) } }, evaluate);
    const d = diagnose(chain, wires, { status: 400, error: null }, r)!;
    expect(d.origins).toEqual(["kind"]);
    expect(wires.map((w) => failureWire(d, w))).toEqual([false, true, false]);
    // The way the absence took is still the path: the explain and the timeline read it.
    expect(d.path.has(wireKey(wires[2]))).toBe(true);
    // The field after it didn't run (drawn faint); the answer fell back (drawn red).
    expect(fellBack(r.traces.get("next")!.outputs)).toBe(false);
    expect(fellBack(r.traces.get("res")!.outputs)).toBe(true);
  });

  it("has nothing to say about a run that didn't fail", () => {
    expect(diagnose(nodes, edges, { status: 200, error: null }, run(rec(["kind", txt("paid")])))).toBeNull();
  });

  it("names a failed outbound call as the origin", () => {
    const call = [n("h", "http_request", [], ["out"], [frozen("method", "GET"), frozen("host", "api.example.com")]), n("f", "field", ["record"], ["out"], [frozen("name", "body")])];
    const blocked = rec(["status", num(0)], ["error", txt("blocked_host")], ["message", txt("api.example.com wasn't granted")]);
    const r = replay(call, [wire("h", "out", "f", "record")], { kind: "tick", route: null, request: null, sourced: [], state_before: {} }, evaluate, new Map([["h", blocked]]));
    const d = diagnose(call, [wire("h", "out", "f", "record")], { status: null, error: "a test" }, r)!;
    expect(d.summary).toBe("the run failed: a test");
    expect(d.issues.get("h")).toEqual({ role: "origin", reason: "the request failed: blocked_host (api.example.com wasn't granted)" });
  });
});

describe("durable runs in a replay", () => {
  it("answer a waiting point from the logged event, and show a token as the log does", () => {
    const nodes = [
      n("w", "await", [], ["out"], [frozen("name", "paid"), frozen("expires", "60")]),
      n("t", "resume_token", [], ["out"], [frozen("await", "paid")]),
    ];
    const base = { kind: "resume", route: null, request: null, sourced: [], state_before: {} };
    const resumed = replay(nodes, [], { ...base, events: { paid: num(1) } }, evalNode);
    expect(resumed.traces.get("w")?.outputs).toEqual([num(1)]);
    expect(resumed.traces.get("t")?.outputs).toEqual([{ type: "Text", value: "‹token:paid›" }]);
    // not delivered yet
    expect(replay(nodes, [], base, evalNode).traces.get("w")?.outputs).toEqual([null]);
  });
});

describe("what a run held and didn't make (the server's notes, skipped)", () => {
  const txt = (value: string): WValue => ({ type: "Text", value });
  const rec = (...fields: [string, WValue][]): WValue => ({ type: "Record", value: fields });

  it("says each note in explain's words, a failure's reason read from the run's steps (skipped.fixture.json, written by holon-author's test)", () => {
    expect(skippedFixture.cases.length).toBeGreaterThan(10);
    expect(skippedFixture.cases.filter((c) => c.timeline).length).toBeGreaterThan(3);
    for (const c of skippedFixture.cases) {
      // The run as the editor reads it: a request's, its steps placed by the route's trace, whose
      // second and third steps are the note's `from` (none when the case has no node).
      const nodes = [n("a", "request", [], ["out"])];
      if (c.from) nodes.push(n("from", c.from.name, [], ["out"], c.from.params as unknown as WParam[]));
      const entry = {
        kind: "request",
        route: "POST /r",
        reads: skippedFixture.reads as unknown as { request: WValue }[],
        skipped: [c.note as unknown as SkippedNote],
        timeline: (c.timeline ?? undefined) as unknown as NodeTiming[] | undefined,
      };
      expect(heldEffects(entry, skippedFixture.trace, nodes)[0]?.reason, c.what).toBe(c.says);
    }
  });

  it("says an engine's position as the body's, and only the message's first line, as explain does", () => {
    expect(bodyPosition("SyntaxError: unexpected token at line 2, col 5 (native)\n  more")).toBe("SyntaxError: unexpected token (the body's line 2, col 5)");
    expect(bodyPosition("Error: no (unknown at :3:11)")).toBe("Error: no (the body's line 3, col 11)");
    expect(bodyPosition("TypeError: not a function")).toBe("TypeError: not a function");
  });

  // A route's handler: a read, a write fed by it, and a function holding a write of its own.
  const nodes = [
    n("got", "collection_get", ["key"], ["out"], [frozen("collection", "tasks")]),
    n("w", "store_write", ["value"], ["out"], [frozen("key", "g")]),
    n("keep", "keep", ["v"], ["out"], [], "Composite"),
  ];
  const trace = { "POST /a": ["got", "w", "keep"], "action card": ["got", "w", "keep"] };
  const reads = [{ request: rec(["collection", txt("tasks")], ["get", txt("t1")]) }];
  const notes: SkippedNote[] = [
    { effect: 'StateWrite("g")', level: "read", at: [0, 1], from: [0, 0], leaf: "collection_get", read: 0 },
    { effect: 'CollectionWrite("kept")', level: "missing", at: [0, 2, 3], from: [0, 2, 1], leaf: "field" },
    { effect: 'DbWrite("shop/orders")', level: "refused", rule: "a value read from a reply that sent a secret back isn't written" },
  ];

  it("places a note on the node that would have made it, a step inside a node on that node, and one with no step at none", () => {
    expect(heldEffects({ kind: "request", route: "POST /a", reads, skipped: notes }, trace, nodes)).toEqual([
      // Named by its node, as the canvas shows it; one with no node by the record's name, as explain says it.
      { id: "w", effect: 'store_write "g"', reason: 'collection_get "tasks" found nothing at tasks[t1]' },
      { id: "keep", effect: "keep", reason: "keep gave nothing: what it read lacked it" },
      { id: null, effect: 'DbWrite("shop/orders")', reason: "refused: a value read from a reply that sent a secret back isn't written" },
    ]);
    // A run from before the notes, or one that held nothing, has none.
    expect(heldEffects({ kind: "request", route: "POST /a" }, trace, nodes)).toEqual([]);
  });

  it("places a run that went on from a wait by its handler, as its first part (explain's run_trace)", () => {
    expect(placedBy({ route: "action card" }, trace)).toEqual({ key: "action card", depth: 2 });
    expect(placedBy({ route: null }, trace)).toEqual({ key: "*", depth: 1 });
    // A route the flow has no trace of is placed by the whole flow's, whatever kind of run it is.
    expect(placedBy({ route: "on mail gone" }, trace)).toEqual({ key: "*", depth: 1 });
    expect(heldEffects({ kind: "resume", route: "action card", reads, skipped: [notes[0]] }, trace, nodes).map((h) => h.id)).toEqual(["w"]);
    // Its steps too: what the resumed part's write computed is read off its node.
    const timeline = [{ path: [0, 1], start_us: 0, end_us: 1, outputs: [num(3)] }];
    expect(nodeOutputs({ kind: "resume", route: "action card", timeline }, trace).get("w")).toEqual([num(3)]);
  });

  it("places a run of every kind on the nodes explain places it on (placed.fixture.json, written by the server's test of a run of every kind)", () => {
    const shared = placedFixture.trace as Record<string, string[]>;
    expect(placedFixture.runs.length).toBeGreaterThan(0);
    for (const run of placedFixture.runs) {
      const timeline = run.paths.map((path) => ({ path, start_us: 0, end_us: 0, outputs: [] }));
      const placed = [...nodeOutputs({ kind: run.kind, route: run.route, timeline }, shared).keys()].sort();
      expect({ kind: run.kind, placed }).toEqual({ kind: run.kind, placed: run.nodes });
    }
  });

  it("reads a failed step's reason as explain does: its own, else one of a step inside it, from the last round", () => {
    const js = [n("j", "js", ["x"], ["out"]), nodes[1]];
    const at = { "POST /a": ["j", "w"] };
    const failed: SkippedNote = { effect: 'StateWrite("g")', level: "failed", at: [0, 1], from: [0, 0], leaf: "js" };
    const said = (timeline: NodeTiming[]) => heldEffects({ kind: "request", route: "POST /a", skipped: [failed], timeline }, at, js)[0].reason;
    expect(said([{ path: [0, 0], start_us: 0, end_us: 1, reason: "out of fuel" } as NodeTiming])).toBe("js failed: out of fuel");
    expect(said([{ path: [0, 0, 2], start_us: 0, end_us: 1, outputs: [rec(["error", txt("TypeError: x is undefined")])] }])).toBe("js failed: TypeError: x is undefined");
    expect(said([{ path: [0, 0], start_us: 0, end_us: 1, round: 0, reason: "an earlier round's" } as NodeTiming, { path: [0, 0], start_us: 2, end_us: 3, round: 1 }])).toBe("js failed");
  });

  it("diagnoses a run that answered and held an effect: the note on its node, the run not failed", () => {
    const run = replay(nodes, [wire("got", "out", "w", "value")], { kind: "request", route: "POST /a", request: null, sourced: [], state_before: {} }, evalNode);
    const held = heldEffects({ kind: "request", route: "POST /a", reads, skipped: notes }, trace, nodes);
    const d = diagnose(nodes, [wire("got", "out", "w", "value")], { status: 200, error: null }, run, held)!;
    expect(d.failed).toBe(false);
    expect(d.summary).toBe("answered 200; 3 effects not made");
    expect(d.origins).toEqual([]);
    expect(d.issues.get("w")).toEqual({ role: "held", reason: 'not made: collection_get "tasks" found nothing at tasks[t1]' });
    expect(d.held.filter((h) => h.id === null).map((h) => h.effect)).toEqual(['DbWrite("shop/orders")']);
    // An action's run has no answer to say (`holon runs` prints none): only what it held.
    expect(diagnose(nodes, [wire("got", "out", "w", "value")], { status: null, error: null }, run, held.slice(0, 1))!.summary).toBe("an effect not made");
    // Without notes, a run that answered has nothing to say, as before.
    expect(diagnose(nodes, [wire("got", "out", "w", "value")], { status: 200, error: null }, run)).toBeNull();
  });

  it("says a failed run's held effect by its note, not as starved", () => {
    const edges = [wire("got", "out", "w", "value")];
    const run = replay(nodes, edges, { kind: "request", route: "POST /a", request: null, sourced: [], state_before: {} }, evalNode);
    const d = diagnose(nodes, edges, { status: 500, error: "a test" }, run, heldEffects({ kind: "request", route: "POST /a", reads, skipped: [notes[0]] }, trace, nodes))!;
    expect(d.failed).toBe(true);
    expect(d.issues.get("w")?.role).toBe("held");
  });

  it("marks a held effect's row not made on the statement graph, apart from a failed one", () => {
    const issues = new Map<string, Issue>([
      ["w", { role: "held", reason: "not made: why" }],
      ["got", { role: "origin", reason: "no field" }],
    ]);
    const drawn = graphRun(new Map([["0:1", ["w"]], ["0:0", ["got"]]]), { order: ["got"], traces: new Map(), step: null, issues, values: false });
    expect(drawn.notMade).toEqual(new Map([["0:1", "not made: why"]]));
    expect(drawn.failed).toEqual(new Map([["0:0", "no field"]]));
  });
});
