import { describe, expect, it } from "vitest";
import { answeredHead, outside, runLabel, runOutcome, startedBy } from "./runs";
import type { LogEntry } from "./server";

const run = (over: Partial<LogEntry>): LogEntry => ({
  seq: 1,
  session: 1,
  at_ms: 0,
  duration_ms: 1,
  kind: "request",
  route: "GET /a",
  method: "GET",
  url: "/a",
  status: 200,
  request: null,
  sourced: [],
  state_before: {},
  outputs: [],
  performed: [],
  response_body: null,
  error: null,
  ...over,
});

describe("runs", () => {
  it("says how a run ended: an error or a 5xx failed, a parked one waits", () => {
    expect(runOutcome(run({}))).toBe("ok");
    expect(runOutcome(run({ status: 404 }))).toBe("ok");
    expect(runOutcome(run({ status: 503 }))).toBe("failed");
    expect(runOutcome(run({ status: null, error: "boom" }))).toBe("failed");
    expect(runOutcome(run({ parked: ["approval"] }))).toBe("waiting");
    // A 5xx of a run that waits isn't a failure (the server's `ran_failed`); an error still is.
    expect(runOutcome(run({ status: 500, parked: ["approval"] }))).toBe("waiting");
    expect(runOutcome(run({ status: 500, parked: ["approval"], error: "boom" }))).toBe("failed");
  });

  it("heads a run's answer by its status, by none where it has none (an action's run)", () => {
    expect(answeredHead(200)).toBe("answered 200");
    expect(answeredHead(null)).toBe("answered");
    expect(answeredHead(undefined)).toBe("answered");
  });

  it("counts what it did outside: the requests it sent and the effects it performed", () => {
    const req = { type: "Null" } as never;
    const r = run({ rounds: [{ exchanges: [{ request: req, response: req }, { request: req, response: req }] }] as never, performed: [{ capability: "Db" }] as never });
    expect(outside(r)).toEqual({ sent: 2, did: 1 });
    expect(outside(run({}))).toEqual({ sent: 0, did: 0 });
  });

  it("labels a run by its route, or what started it", () => {
    expect(runLabel(run({}))).toBe("GET /a");
    expect(runLabel(run({ route: null }))).toBe("GET /a (no route)");
    expect(runLabel(run({ kind: "tick", route: null }))).toBe("clock tick");
  });

  it("says who started a run: whoever ran it through the server, else what does on its own", () => {
    expect(startedBy("trigger", "ada")).toBe("ada");
    expect(startedBy("request", "claude")).toBe("claude");
    expect(startedBy("request", undefined)).toBe("a request on its port");
    expect(startedBy("tick", null)).toBe("its clock");
    expect(startedBy("trigger", null)).toBe("its action (who ran it isn't on record)");
  });

  it("names a run another flow's run started by that run's first eight", () => {
    const run = "68251d6b4058e2118585013a5ca37d32a88c49e7a3b6fed4b89c96acbd9b058a";
    expect(startedBy("trigger", `flow approved-payout, run ${run}`)).toBe("flow approved-payout, run 68251d6b…");
  });
});
