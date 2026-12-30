// Every sample flow builds from the live catalog and derives through the real core (the wasm
// package, loaded from disk): a server sample becomes a server unit with one endpoint per request
// node, a clock sample projects whole, and none asks for more than it uses (an unknown leaf would
// make core fail closed and ask for everything). A sample that stops building fails here, so the
// samples can't silently rot as core changes (CLAUDE.md).

import { readFileSync } from "node:fs";
import { join } from "node:path";
import { beforeAll, describe, expect, it } from "vitest";
import { initSync, Evaluator, primitive_catalog, primitive_docs } from "../wasm/holon_wasm.js";
import { buildPreimage, type WUnit, type WValue } from "./holon";
import { deriveServer, flowAsNode, flowUnitHash, lighterTriggers, takesTrigger, tieEdge, TRIGGER, triggersOf, untiedSinks, withTriggers } from "./canvasOps";
import {
  BOUNDARY_IN,
  BOUNDARY_OUT,
  boundaryRenames,
  freezeInner,
  innerCanvas,
  replaceComposite,
  settleBoundary,
  type BoundaryData,
  type BoundaryPort,
} from "./composites";
import { foldLevels } from "./CompositeOverlay";
import { CATALOG_GROUPS } from "./paletteGroups";
import { documentUnits, knownNames, nameOf, restoreDocument } from "./docUnits";
import { describeItem, describeItemSending, manifestItems, manifestTrigger, permissionKind } from "./holon";
import type { PrimitiveNodeType } from "./PrimitiveNode";
import type { Edge } from "@xyflow/react";
import { buildSample, samples } from "./samples";
import { settingsOf } from "./tabs";
import { textSettings } from "./deploymentSettings";
import { compilerLaid } from "./canvasTidy";
import { bindingsOf, compileHolon } from "./holonText";
import { templateDoc, templateNames } from "./templates";
import { nodeDescriber } from "./NodeDocs";
import { restoreUnits } from "./docUnits";

let catalog: Map<string, WUnit>;

// The sample list comes from the wasm module, and tests are made from it: loaded before they are.
initSync({ module: readFileSync(join(process.cwd(), "wasm", "holon_wasm_bg.wasm")) });

/** holon-author's LIMIT_NAMES, as its source lists them. */
const LIMIT_NAMES = [...(/pub const LIMIT_NAMES: \[&str; \d+\] = \[([\s\S]*?)\];/.exec(readFileSync(join(process.cwd(), "..", "crates", "holon-author", "src", "lib.rs"), "utf8"))![1].matchAll(/"([a-z_]+)"/g))].map((m) => m[1]);
/** Each unit a deployment block writes a limit in, as a number of the family's smallest. */
const UNITS: Record<string, number> = { ms: 1, seconds: 1000, minutes: 60000, bytes: 1, kib: 1 << 10, mib: 1 << 20, gib: 1 << 30 };
/** A limit's name as a deployment block writes it (`run_budget_minutes`): the server's name
 *  (`run_budget_ms`) and what a value written so is multiplied by in the server's unit. */
function serverLimit(written: string): [string, number] {
  if (LIMIT_NAMES.includes(written)) return [written, 1];
  const unit = Object.keys(UNITS).find((u) => written.endsWith(`_${u}`))!;
  const base = written.slice(0, -unit.length - 1);
  const name = LIMIT_NAMES.find((n) => n === base || Object.keys(UNITS).some((u) => n === `${base}_${u}`))!;
  const own = name === base ? "bytes" : name.slice(base.length + 1);
  return [name, UNITS[unit] / UNITS[own]];
}

beforeAll(() => {
  catalog = new Map();
  for (const u of primitive_catalog() as WUnit[]) if (u.body.kind === "Primitive") catalog.set(u.body.name, u);
});

/** What deploying `sample` asks for, by consent name, or why it can't deploy. */
function derive(name: string): { caps: string[]; endpoints: number; clocks: number; files: number; actions: number } {
  const sample = samples().find((s) => s.name === name)!;
  const doc = buildSample(sample, new Evaluator());
  const nodes = doc.nodes as PrimitiveNodeType[];
  const edges = doc.edges as Edge[];
  // Derived in a fresh workspace, from what the document carries: as opening it does.
  const ev = new Evaluator();
  restoreUnits(doc, ev);
  // The unit deploying it would deploy (and the flows page derives a saved flow's manifest from).
  const hash = flowUnitHash(nodes, edges, ev, sample.port ?? "8080", doc.server ?? {});
  const server = deriveServer(nodes, edges, ev, sample.port ?? "", doc.server ?? {});
  const endpoints = sample.port ? server.endpoints.length : 0;
  const caps = (ev.capability_names(hash) as string[]).sort();
  return { caps, endpoints, clocks: server.clocks.length, files: server.files.length, actions: server.actions.length };
}


/** What a TypeScript flow's action computes, its own nodes (its input, its answer) taken off: a
 *  canvas nothing starts, as a person draws one, and as no text writes. */
function handlerless(doc: ReturnType<typeof compileHolon>["doc"]) {
  const own = new Set((doc.nodes as { id: string; data: { name: string } }[]).filter((n) => n.data.name === "action" || n.data.name === "respond").map((n) => n.id));
  const edges = (doc.edges as { source: string; target: string }[]).filter((e) => !own.has(e.source) && !own.has(e.target));
  return { ...doc, nodes: (doc.nodes as { id: string }[]).filter((n) => !own.has(n.id)), edges };
}

describe("sample flows", () => {
  it("have unique names, and a port, a clock, new files or an action to start them", () => {
    expect(new Set(samples().map((s) => s.name)).size).toBe(samples().length);
    for (const s of samples()) {
      // Without a port, its every(…) or on.file handlers start it, or a person running an action.
      const d = derive(s.name);
      expect(Boolean(s.port) || d.clocks > 0 || d.files > 0 || d.actions > 0, s.name).toBe(true);
    }
    const ports = samples().flatMap((s) => (s.port ? [s.port] : []));
    expect(new Set(ports).size, "each server its own port").toBe(ports.length);
    // Every sample is built here, so its time grows with each one added: a limit that fits a single case doesn't fit it on a busy machine.
  }, 30_000);

  it("are laid out on the compiler's grid, so they open tidied (canvasTidy.compilerLaid)", () => {
    for (const s of samples()) {
      const nodes = buildSample(s, new Evaluator()).nodes as PrimitiveNodeType[];
      if (nodes.length > 1) expect(compilerLaid(nodes), s.name).toBe(true);
    }
    // Every sample is built here too, as above.
  }, 30_000);

  for (const s of samples()) {
    it(`${s.name} builds, derives, and asks for exactly what it uses`, () => {
      const doc = buildSample(s, new Evaluator());
      const template = (name: string) => (doc.nodes as PrimitiveNodeType[]).filter((n) => n.data.name === name && n.data.body.kind === "Template");
      const { caps, endpoints, clocks, files } = derive(s.name);
      expect(endpoints).toBe(template("request").length);
      expect(clocks, "each every block a clock").toBe(template("every").length);
      expect(files, "each on file block a file handler").toBe(template("on_file").length);
      expect(caps.some((c) => c.includes("<unknown>") || c.includes("Spawn")), `${s.name} saturated: ${caps}`).toBe(false);
      for (const secret of s.secrets ?? []) expect(caps).toContain(`SecretRead("${secret.name}")`);
      // What it can run without is something it uses, and never what starts it.
      for (const item of s.optional ?? []) {
        expect(caps).toContain(item);
        expect(item).not.toBe(manifestTrigger(caps));
      }
      // Its deployment block's `keep` and `limits` open as the limits the deploy asks for, each
      // limit by the server's name and in its unit.
      const said = /^flow\([\s\S]*?\)$/m.exec(s.text)?.[0] ?? "";
      const keep = /keep: \{ (?:runs: (\d+))?(?:, )?(?:days: (\d+))? \}/.exec(said);
      const limits: Record<string, number> = keep ? { ...(keep[1] ? { keep_runs: Number(keep[1]) } : {}), ...(keep[2] ? { keep_run_days: Number(keep[2]) } : {}) } : {};
      for (const [, written, n] of (/limits: \{ ([^}]*) \}/.exec(said)?.[1] ?? "").matchAll(/(\w+): (\d+)/g)) {
        const [name, factor] = serverLimit(written);
        limits[name] = Number(n) * factor;
      }
      expect(settingsOf(doc.server).requirements?.limits ?? {}).toEqual(limits);
      // Its `tags` and `taint` open as the settings' own, as written.
      const listed = (name: string) => [...(new RegExp(`${name}: \\[([^\\]]*)\\]`).exec(said)?.[1] ?? "").matchAll(/"([^"]+)"/g)].map((m) => m[1]);
      for (const name of ["tags", "taint"] as const) expect(settingsOf(doc.server)[name] ?? [], name).toEqual(listed(name));
      // Its tags are in its manifest.
      expect(manifestItems(caps, { tags: settingsOf(doc.server).tags }).filter((i) => i.startsWith("Tag("))).toEqual(listed("tags").map((t) => `Tag("${t}")`));
      // Its first deploy starts from what its text says: its limits, and what it can run without.
      const first = textSettings(settingsOf(doc.server));
      expect(first.requirements?.limits ?? {}).toEqual(limits);
      expect(first.requirements?.optional ?? []).toEqual([...(s.optional ?? [])].sort());
    });
  }

  it("list a manifest as the server does: capabilities, then requirements, sorted", () => {
    expect(manifestItems(derive("guarded-api").caps, { limits: { max_requests: 80 }, plain_http: ["a.local:8080"], private_addresses: true })).toEqual([
      "Limit(max_requests=80)",
      "NetworkIngress",
      'PlainHttp("a.local:8080")',
      "PrivateAddresses",
      'SecretRead("api_token")',
      'SecretRead("receipt_key")',
    ]);
    expect(manifestItems(derive("hello-api").caps)).toEqual(["NetworkIngress"]);
    // A flow on new files: its trigger names the folder, and it calls the host it sends them to.
    const drop = derive("drop-box").caps;
    expect(drop).toEqual(['FileArrival("drop")', 'FileWrite("receipts")', 'HttpRequest("httpbin.org")']);
    expect(manifestTrigger(drop)).toBe('FileArrival("drop")');
    // A channel: one permission to send on it, one to let callers subscribe.
    const board = derive("live-board").caps;
    expect(board).toContain('ChannelSend("updates")');
    expect(board).toContain('ChannelRead("updates")');
    // A streamed reply is a call like any other: to its host, with the key it reads.
    const chat = derive("chat-proxy").caps;
    expect(chat).toContain('HttpRequest("api.anthropic.com")');
    expect(chat).toContain('SecretRead("anthropic_api_key")');
    // A piped call sends on its channel.
    expect(chat).toContain('ChannelSend("room")');
    // A chat over WebSockets: holding connections on its path, and the channel it sends on and
    // lets them subscribe to.
    const room = derive("room").caps;
    expect(room).toContain('WebSocket("/room/:name")');
    expect(room).toContain('ChannelSend("room")');
    expect(room).toContain('ChannelRead("room")');
    expect(describeItem('WebSocket("/room/:name")')).toBe("hold WebSocket connections on /room/:name, and run on each message");
    const gemini = derive("gemini-chat").caps;
    expect(gemini).toContain('HttpRequest("generativelanguage.googleapis.com")');
    expect(gemini).toContain('SecretRead("gemini_api_key")');
    // An agent held to its interface asks for no more than a chat does: its one host, its key,
    // its games, the channel its replies stream on; the rules are code that reaches nothing
    // outside.
    expect(derive("chess").caps).toEqual([
      'ChannelRead("replies")',
      'ChannelSend("replies")',
      "Clock",
      'CollectionRead("games")',
      'CollectionWrite("games")',
      'HttpRequest("generativelanguage.googleapis.com")',
      "NetworkIngress",
      'SecretRead("gemini_api_key")',
    ]);
    // An n8n node translated into text asks for what its description said: the host of its
    // requestDefaults and the one two operations name as their own baseURL, each a permission,
    // and its credential as a secret it runs without; its one js holon reaches nothing outside.
    const dex = derive("dexpaprika").caps;
    expect(dex).toEqual(['HttpRequest("api-pro.dexpaprika.com")', 'HttpRequest("api.dexpaprika.com")', "NetworkIngress", 'SecretRead("dexpaprika_key")']);
    const dexOptional = samples().find((s) => s.name === "dexpaprika")!.optional;
    expect(permissionKind('SecretRead("dexpaprika_key")', dexOptional, manifestTrigger(dex)).kind).toBe("optional");
    // An action agents may run is a grant of its own, which a person can take back without
    // pausing the flow.
    const ticker = derive("ticker").caps;
    expect(ticker).toContain('Action("reset")');
    expect(manifestItems(ticker, { agents: ["reset"] })).toContain('AgentRuns("reset")');
    expect(manifestItems(ticker)).not.toContain('AgentRuns("reset")');
    expect(permissionKind('AgentRuns("reset")', [], manifestTrigger(ticker)).kind).toBe("optional");
    expect(describeItem('AgentRuns("reset")')).toBe("let agents run its action reset");
    // And whether agents may read its log lines: one item, optional, asked for by its own setting.
    expect(manifestItems(ticker, { agent_logs: true })).toContain("AgentReadsLogs");
    expect(manifestItems(ticker)).not.toContain("AgentReadsLogs");
    expect(permissionKind("AgentReadsLogs", [], manifestTrigger(ticker)).kind).toBe("optional");
    expect(describeItem("AgentReadsLogs")).toBe("let agents read its log lines");
    // Running another flow's action is a permission naming the flow and the action: the shop's
    // approval says so, and the flow it calls is the sample billing.
    const shop = derive("shop").caps;
    expect(shop).toContain('RunsAction("billing/charge")');
    expect(shop).toContain('RunsAction("billing/refund")');
    expect(manifestTrigger(shop)).toBe("NetworkIngress");
    expect(describeItem('RunsAction("billing/charge")')).toBe("run the action charge of the flow billing");
    expect(derive("billing").caps).toContain('Action("charge")');
    expect(describeItem("NetworkIngress")).toBe("receive requests");
    // The approval says where each secret goes, beside it (the deploy preview's `sent`).
    const sent = { slack_webhook_path: ["hooks.slack.com"] };
    expect(describeItemSending('SecretRead("slack_webhook_path")', sent)).toBe('read the secret "slack_webhook_path", and send it to https://hooks.slack.com');
    expect(describeItemSending('SecretRead("stripe_webhook_secret")', sent)).toBe('read the secret "stripe_webhook_secret"');
    expect(describeItemSending("NetworkIngress", undefined)).toBe("receive requests");
  });

  it("tell required permissions from optional ones, the trigger always required", () => {
    const { caps } = derive("guarded-api");
    const optional = samples().find((s) => s.name === "guarded-api")!.optional;
    const trigger = manifestTrigger(caps);
    expect(trigger).toBe("NetworkIngress");
    expect(manifestTrigger(derive("heartbeat").caps)).toBe("Clock");
    expect(permissionKind('SecretRead("receipt_key")', optional, trigger).kind).toBe("optional");
    expect(permissionKind('SecretRead("api_token")', optional, trigger).kind).toBe("required");
    expect(permissionKind("NetworkIngress", ["NetworkIngress"], trigger).kind, "a trigger even if marked").toBe("required");
  });

  it("place a whole flow as a node: one unit, wherever it's placed, that works", () => {
    const ev = new Evaluator();
    const doc = buildSample(samples().find((s) => s.name === "slugs")!, ev);
    const placed = (doc.nodes as PrimitiveNodeType[]).filter((n) => n.data.body.kind === "Composite" && n.data.name === "slugify");
    expect(placed.length).toBe(2);
    const hashes = new Set(placed.map((n) => (n.data.body.kind === "Composite" ? n.data.body.hash : "")));
    expect(hashes.size, "the same unit twice").toBe(1);
    // Beside them, the trigger it is reached by and its failure: `text.toLowerCase()` reads `text`
    // first, which can fail (stage 3 step 8).
    expect(placed[0].data.inputs.map((p) => p.name)).toEqual(["text", "trigger"]);
    expect(placed[0].data.outputs.map((p) => p.name)).toEqual(["slug", "failed"]);
    const [hash] = hashes;
    const unit = ev.get_unit(hash) as WUnit;
    const out = ev.eval(buildPreimage(unit), [{ type: "Text", value: "Hello Holon World" }, { type: "Boolean", value: true }]) as (WValue | null)[];
    expect(out[0]).toEqual({ type: "Text", value: "hello-holon-world" });
    expect(out[1] ?? null, "no failure").toBeNull();
    expect(doc.units?.length, "its closure travels with the document").toBeGreaterThan(0);
  });

  it("place a holon that reads and writes outside: its ports are what they say, its needs in the manifest", () => {
    const ev = new Evaluator();
    const doc = buildSample(samples().find((s) => s.name === "slugs")!, ev);
    const publish = (doc.nodes as PrimitiveNodeType[]).find((n) => n.data.name === "publish")!;
    if (publish.data.body.kind !== "Composite") throw new Error("not a composite");
    const unit = ev.get_unit(publish.data.body.hash) as WUnit;
    // Evaluated offline: no clock or secret is sourced, so the post isn't put and the receipt is
    // unsigned; the state write still comes out, naming the slug. Each output is what it's named.
    // Its writes wait for its trigger, last (docs/L4s/triggers-L4.md §3): given here.
    expect(publish.data.inputs.map((p) => p.name)).toEqual(["slug", "author", "trigger"]);
    const out = ev.eval(buildPreimage(unit), [{ type: "Text", value: "hello-holon" }, { type: "Text", value: "ada" }, { type: "Boolean", value: true }]) as (WValue | null)[];
    const untriggered = ev.eval(buildPreimage(unit), [{ type: "Text", value: "hello-holon" }, { type: "Text", value: "ada" }, null]) as (WValue | null)[];
    expect(untriggered[publish.data.outputs.findIndex((p) => p.name === "write")] ?? null, "no trigger, no write").toBeNull();
    const at = (name: string) => out[publish.data.outputs.findIndex((p) => p.name === name)] ?? null;
    expect(at("receipt")).toEqual({ type: "Text", value: "unsigned" });
    expect(at("write")).toEqual({ type: "Effect", value: { sink: "store_write:last_post", payload: { type: "Text", value: "hello-holon" } } });
    expect(at("put")).toBeNull();
    // Everything it reads and writes inside is in the flow's manifest; the receipt key optional.
    const { caps } = derive("slugs");
    for (const c of ["Clock", 'CollectionWrite("posts")', 'CollectionRead("posts")', 'StateWrite("last_post")', 'SecretRead("receipt_key")']) {
      expect(caps).toContain(c);
    }
  });

  it("place a saved flow as one node: grouped whole, holons inside it and all; never a server", () => {
    // A flow without routes that itself holds a holon: slugify, then uppercase.
    const saved = handlerless(
      compileHolon(
        `import { action, flow } from "holon"

flow("shout")

function slugify(text) {
  return text.toLowerCase().split(" ").join("-")
}

export const run = action((input) => slugify(input).toUpperCase())
`,
        new Evaluator(),
      ).doc,
    );
    // Placed in another flow's workspace, from what the saved document carries.
    const ev = new Evaluator();
    const placed = flowAsNode("shout", saved, ev, "shout-1", { x: 0, y: 0 });
    if (!placed.ok) throw new Error(placed.message);
    expect(placed.node.data.name).toBe("shout");
    // Its input and its answer, and beside them what the text's action fed besides: slugify's
    // trigger, the guard that holds the upper-casing past slugify's failure, and the failure the
    // action answers with (`uncaught`), as a body that can fail is lowered (stage 3 steps 6, 8:
    // `text.toLowerCase()` reads `text` first). A canvas a person draws has none of these.
    expect([placed.node.data.inputs.map((p) => p.name), placed.node.data.outputs.map((p) => p.name)]).toEqual([
      ["slugify · text", "slugify · trigger", "guard · value"],
      ["uppercase · out", "uncaught · uncaught"],
    ]);
    const body = placed.node.data.body;
    if (body.kind !== "Composite") throw new Error("not a composite");
    const reached = { type: "Boolean" as const, value: true };
    const out = ev.eval(buildPreimage(ev.get_unit(body.hash) as WUnit), [{ type: "Text", value: "Hello Holon" }, reached, reached]) as (WValue | null)[];
    expect(out[0]).toEqual({ type: "Text", value: "HELLO-HOLON" });
    expect(out[1] ?? null, "no failure").toBeNull();

    const server = buildSample(samples().find((s) => s.name === "hello-api")!, new Evaluator());
    const refused = flowAsNode("hello-api", server, new Evaluator(), "x", { x: 0, y: 0 });
    expect(refused.ok ? "" : refused.message).toContain("has routes");
    const empty = flowAsNode("e", { nodes: [], edges: [] }, new Evaluator(), "x", { x: 0, y: 0 });
    expect(empty.ok ? "" : empty.message).toContain("empty");
  });

  it("tie a sink to its trigger: a saved canvas gets the port and its route's tie, one left untied is flagged", () => {
    const doc = buildSample(samples().find((s) => s.name === "counter")!, new Evaluator());
    const nodes = doc.nodes as PrimitiveNodeType[];
    const edges = doc.edges as Edge[];
    expect(triggersOf(nodes).map((t) => t.label)).toEqual(["GET /hit", "POST /visits/:id", "GET /last"]);
    expect(untiedSinks(nodes, edges).size, "the language ties every sink").toBe(0);
    // As saved before sinks took their trigger: no port, no tie.
    const old = nodes.map((n) => (n.data.body.kind === "Primitive" && takesTrigger(n) ? { ...n, data: { ...n.data, inputs: n.data.inputs.filter((p) => p.name !== TRIGGER) } } : n));
    const back = withTriggers(old, edges.filter((e) => e.targetHandle !== TRIGGER), primitive_catalog() as WUnit[]);
    expect(back.nodes.map((n) => n.data.inputs.map((p) => p.name))).toEqual(nodes.map((n) => n.data.inputs.map((p) => p.name)));
    // Each write in a route's group (wired to its request, however far) is tied to it: as many
    // ties as the language makes, a write's, a call's and a read's of a part (stage 3 step 4).
    expect(untiedSinks(back.nodes, back.edges).size).toBe(0);
    expect(back.edges.filter((e) => e.targetHandle === TRIGGER).length).toBe(edges.filter((e) => e.targetHandle === TRIGGER).length);
    // A write dropped on its own is flagged, and its fix ties it.
    const write = nodes.find((n) => n.data.name === "store_write")!;
    const dropped = [...back.nodes, { ...write, id: "store_write-99" }];
    expect([...untiedSinks(dropped, back.edges)]).toEqual(["store_write-99"]);
    const fixed = [...back.edges, tieEdge("store_write-99", triggersOf(dropped)[0])];
    expect(untiedSinks(dropped, fixed).size).toBe(0);
    // Trigger wires are drawn lighter.
    expect(lighterTriggers(fixed).filter((e) => e.style?.opacity !== undefined).length).toBe(fixed.filter((e) => e.targetHandle === TRIGGER).length);
    // So is what starts a respond, the request it answers, given the nodes; and a trigger wire a
    // failed run draws as its failure stays in its colour, as plain to see, dashed.
    const answers = new Set(dropped.filter((n) => n.data.name === "respond" && n.data.body.kind === "Template").map((n) => n.id));
    const startsAnswer = fixed.filter((e) => answers.has(e.target) && e.targetHandle === "request");
    expect(startsAnswer.length).toBeGreaterThan(0);
    const drawn = lighterTriggers(fixed, dropped);
    expect(drawn.filter((e) => e.style?.opacity !== undefined).length).toBe(fixed.filter((e) => e.targetHandle === TRIGGER).length + startsAnswer.length);
    const failed = fixed.map((e) => (e.targetHandle === TRIGGER ? { ...e, animated: true, style: { stroke: "var(--bad)", strokeWidth: 2.6 } } : e));
    for (const e of lighterTriggers(failed, dropped).filter((x) => x.targetHandle === TRIGGER)) {
      expect(e.style).toEqual({ stroke: "var(--bad)", strokeWidth: 2.6, strokeDasharray: "6 3" });
    }
    // The same wires in give the same wires out, so the canvas doesn't draw them again; a wire
    // that changed is drawn anew.
    const again = lighterTriggers(fixed, dropped);
    again.forEach((e, i) => expect(e, e.id).toBe(drawn[i]));
    const moved = fixed.map((e) => (e.targetHandle === TRIGGER ? { ...e } : e));
    lighterTriggers(moved, dropped).forEach((e, i) => (moved[i].targetHandle === TRIGGER ? expect(e).not.toBe(drawn[i]) : expect(e).toBe(drawn[i])));
    // Already migrated, it is left as it is.
    expect(withTriggers(nodes, edges, primitive_catalog() as WUnit[]).nodes).toBe(nodes);
  });

  it("say what every node does: core's primitives, the templates, a holon from what it is", () => {
    const raw = primitive_docs() as Map<string, string>;
    const docs = raw instanceof Map ? raw : new Map(Object.entries(raw as Record<string, string>));
    for (const name of catalog.keys()) expect(docs.get(name), name).toBeTruthy();
    for (const t of templateNames()) expect(templateDoc(t)?.length, t).toBeGreaterThan(40);
    const describe = nodeDescriber(docs, () => 5);
    const port = (name: string) => ({ name, ty: "Text" as const });
    expect(describe({ name: "split", body: { kind: "Primitive" }, inputs: [], outputs: [] })).toBe(docs.get("split"));
    expect(describe({ name: "respond", body: { kind: "Template" }, inputs: [], outputs: [] })).toBe(templateDoc("respond"));
    const holon = describe({ name: "slugify", body: { kind: "Composite", hash: "h" }, inputs: [port("text")], outputs: [port("slug")] });
    expect(holon).toContain("of 5 nodes");
    expect(holon).toContain("Takes text; gives slug");
  });

  it("open a holon as a canvas of its own: its nodes, its wires, its boundary and what that is wired to", () => {
    const ev = new Evaluator();
    const doc = buildSample(samples().find((s) => s.name === "slugs")!, ev);
    const nodes = doc.nodes as PrimitiveNodeType[];
    const edges = doc.edges as Edge[];
    const publish = nodes.find((n) => n.data.name === "publish")!;
    const opened = innerCanvas(publish, nodes, edges, ev);
    if (!opened.ok) throw new Error(opened.message);
    // The holon's leaves, plus the pass-throughs its thrice-used `slug` input and its trigger share
    // (a guard and its constant true each), as the language lowers it (docs/LANGUAGE.md, step 3).
    expect(opened.childIds.length).toBe(13);
    expect(opened.nodes.length).toBe(15);
    const boundary = (id: string) => opened.nodes.find((n) => n.id === id)!.data as BoundaryData;
    // slug arrives through the `?? ""` at the call site (a default), author straight from slugify,
    // the trigger through the guard of the route's early return (`if (req.json?.title ===
    // undefined || req.json?.author === undefined) return status(400)`): the call is made only
    // past it. slugify gives its failure too (stage 3 step 8), so its slug is named.
    expect(boundary(BOUNDARY_IN).ports.map((p) => [p.name, p.outside])).toEqual([
      ["slug", ["default"]],
      ["author", ["slugify.slug"]],
      ["trigger", ["guard"]],
    ]);
    expect(boundary(BOUNDARY_OUT).ports.map((p) => [p.name, p.outside])).toEqual([
      ["put", []],
      ["receipt", ["with_field.value"]],
      ["write", []],
    ]);
    // Every wire lands on a real port: inside, and through the boundary both ways.
    const ports = new Map(opened.nodes.map((n) => [n.id, n]));
    for (const e of opened.edges) {
      expect(ports.has(e.source) && ports.has(e.target), e.id).toBe(true);
    }
    // slug and the trigger enter once each, through the pass-throughs that fan out inside.
    expect(opened.edges.filter((e) => e.source === BOUNDARY_IN).length).toBe(3);
    expect(opened.edges.filter((e) => e.target === BOUNDARY_OUT).length).toBe(3);
    // Laid out by how far data has come: no two nodes on the same spot.
    const spots = new Set(opened.nodes.map((n) => `${n.position.x},${n.position.y}`));
    expect(spots.size).toBe(opened.nodes.length);
    // A primitive isn't a composite.
    expect(innerCanvas(nodes.find((n) => n.data.name === "record")!, nodes, edges, ev).ok).toBe(false);
  });

  it("freeze an inner canvas back into a composite: unchanged, the same unit; edited, a new one", () => {
    const ev = new Evaluator();
    const doc = buildSample(samples().find((s) => s.name === "slugs")!, ev);
    const nodes = doc.nodes as PrimitiveNodeType[];
    const publish = nodes.find((n) => n.data.name === "publish")!;
    const opened = innerCanvas(publish, nodes, doc.edges as Edge[], ev);
    if (!opened.ok) throw new Error(opened.message);
    const canvas = { nodes: opened.nodes, edges: opened.edges };
    const same = freezeInner(canvas, ev);
    if (!same.ok) throw new Error(same.message);
    expect(same.hash, "nothing changed: the very same unit").toBe(publish.data.body.kind === "Composite" ? publish.data.body.hash : "");
    expect(same.inputs.map((p) => p.name)).toEqual(["slug", "author", "trigger"]);

    // Renaming a boundary port renames it on the node only: the unit is the same.
    const renamed = {
      nodes: canvas.nodes.map((n) => (n.id === BOUNDARY_IN ? { ...n, data: { ...(n.data as BoundaryData), ports: (n.data as BoundaryData).ports.map((p) => (p.name === "slug" ? { ...p, name: "key" } : p)) } } : n)),
      edges: canvas.edges.map((e) => (e.source === BOUNDARY_IN && e.sourceHandle === "slug" ? { ...e, sourceHandle: "key" } : e)),
    };
    const same2 = freezeInner(renamed, ev);
    if (!same2.ok) throw new Error(same2.message);
    expect(same2.hash).toBe(same.hash);
    expect(same2.inputs.map((p) => p.name)).toEqual(["key", "author", "trigger"]);
    // Changing what's inside is another unit: the receipt's fallback, say.
    const edited = {
      ...canvas,
      nodes: canvas.nodes.map((n) => {
        const d = n.data as PrimitiveNodeType["data"];
        if (d.name !== "default" || !d.params?.some((p) => p.kind === "Frozen" && p.value === "unsigned")) return n;
        return { ...n, data: { ...d, params: d.params.map((p) => (p.name === "value" ? { ...p, value: "not signed" } : p)) } };
      }),
    };
    const other = freezeInner(edited, ev);
    if (!other.ok) throw new Error(other.message);
    expect(other.hash).not.toBe(same.hash);
    const out = ev.eval(buildPreimage(ev.get_unit(other.hash) as WUnit), [{ type: "Text", value: "x" }, { type: "Text", value: "y" }, { type: "Boolean", value: true }]) as (WValue | null)[];
    expect(out[1]).toEqual({ type: "Text", value: "not signed" });

    // An input feeds one port; an output needs a source.
    const authorEdge = canvas.edges.find((e) => e.source === BOUNDARY_IN && e.sourceHandle === "author")!;
    const fanned = { ...canvas, edges: [...canvas.edges, { ...authorEdge, id: "again", target: canvas.edges.find((e) => e.source === BOUNDARY_IN && e.sourceHandle === "slug")!.target }] };
    const twice = freezeInner(fanned, ev);
    expect(twice.ok ? "" : twice.message).toContain("feeds 2 ports");
    const unfed = { ...canvas, edges: canvas.edges.filter((e) => !(e.target === BOUNDARY_OUT && e.targetHandle === "receipt")) };
    const lost = freezeInner(unfed, ev);
    expect(lost.ok ? "" : lost.message).toContain(`output "receipt" isn't fed`);
  });

  it("apply an edited inner canvas: the flow's node becomes the new version, its wires following renamed ports", () => {
    const ev = new Evaluator();
    const doc = buildSample(samples().find((s) => s.name === "slugs")!, ev);
    const nodes = doc.nodes as PrimitiveNodeType[];
    const edges = doc.edges as Edge[];
    const publish = nodes.find((n) => n.data.name === "publish")!;
    const opened = innerCanvas(publish, nodes, edges, ev);
    if (!opened.ok) throw new Error(opened.message);
    // Rename the input "slug" to "key", and drop the output "receipt".
    const port = (side: string, f: (ps: BoundaryPort[]) => BoundaryPort[]) => (n: (typeof opened.nodes)[number]) =>
      n.id === side ? { ...n, data: { ...(n.data as BoundaryData), ports: f((n.data as BoundaryData).ports) } } : n;
    const canvas = {
      nodes: opened.nodes.map(port(BOUNDARY_IN, (ps) => ps.map((p) => (p.name === "slug" ? { ...p, name: "key" } : p)))).map(port(BOUNDARY_OUT, (ps) => ps.filter((p) => p.name !== "receipt"))),
      edges: opened.edges
        .map((e) => (e.source === BOUNDARY_IN && e.sourceHandle === "slug" ? { ...e, sourceHandle: "key" } : e))
        .filter((e) => !(e.target === BOUNDARY_OUT && e.targetHandle === "receipt")),
    };
    const renames = boundaryRenames(canvas);
    expect([...renames.inputs]).toEqual([["slug", "key"]]);
    const frozen = freezeInner(canvas, ev);
    if (!frozen.ok) throw new Error(frozen.message);
    const done = replaceComposite(nodes, edges, publish.id, frozen, renames);
    const after = done.nodes.find((n) => n.id === publish.id)!;
    expect(after.data.body.kind === "Composite" && after.data.body.hash).toBe(frozen.hash);
    expect(after.data.inputs.map((p) => p.name)).toEqual(["key", "author", "trigger"]);
    expect(done.edges.filter((e) => e.target === publish.id).map((e) => e.targetHandle).sort()).toEqual(["author", "key", "trigger"]);
    // The wire from "receipt" is gone, and said so.
    expect(done.dropped.map((e) => e.sourceHandle)).toEqual(["receipt"]);
    // Settled: freezing it again unchanged is the same unit, with nothing renamed.
    const settled = settleBoundary(canvas, frozen);
    expect(boundaryRenames(settled).inputs.size).toBe(0);
    const again = freezeInner(settled, ev);
    expect(again.ok && again.hash).toBe(frozen.hash);
  });

  it("fold a changed level into the one above, deepest first", () => {
    const ev = new Evaluator();
    const doc = buildSample(samples().find((s) => s.name === "slugs")!, ev);
    const nodes = doc.nodes as PrimitiveNodeType[];
    const publish = nodes.find((n) => n.data.name === "publish")!;
    const opened = innerCanvas(publish, nodes, doc.edges as Edge[], ev);
    if (!opened.ok) throw new Error(opened.message);
    const top = { title: "publish", nodeId: publish.id, nodes: opened.nodes, edges: opened.edges, dirty: false };
    // A level below it: an inner canvas of its own (here, publish again under a made-up node id),
    // its fallback receipt changed.
    const inner = { ...top, nodeId: "deeper", dirty: true, nodes: top.nodes.map((n) => {
      const d = n.data as PrimitiveNodeType["data"];
      if (d.name !== "default" || !d.params?.some((p) => p.kind === "Frozen" && p.value === "unsigned")) return n;
      return { ...n, data: { ...d, params: d.params.map((p) => (p.name === "value" ? { ...p, value: "not signed" } : p)) } };
    }) };
    const host = { ...top, nodes: [...top.nodes, { ...publish, id: "deeper" }] };
    const folded = foldLevels([host, inner], 0, (c) => freezeInner(c, ev));
    if (typeof folded === "string") throw new Error(folded);
    const placed = folded[0].nodes.find((n) => n.id === "deeper") as PrimitiveNodeType;
    expect(folded[0].dirty).toBe(true);
    expect(placed.data.body.kind === "Composite" && placed.data.body.hash).not.toBe(publish.data.body.kind === "Composite" && publish.data.body.hash);
    // A level that can't be frozen says which and why.
    const broken = { ...inner, edges: inner.edges.filter((e) => e.target !== BOUNDARY_OUT) };
    expect(foldLevels([host, broken], 0, (c) => freezeInner(c, ev))).toContain(`publish: the output "put" isn't fed`);
  });

  it("carry the names of the holons in a flow, nested ones too, and teach them back on open", () => {
    const ev = new Evaluator();
    const { doc } = compileHolon(
      `import { action, flow } from "holon"

flow("nested")

function innerHolon(text) {
  return text.toUpperCase()
}

function outerHolon(text) {
  return innerHolon(text)
}

export const run = action((input) => outerHolon(input))
`,
      ev,
    );
    expect(Object.values(doc.names ?? {}).sort()).toEqual(["innerHolon", "outerHolon"]);
    const innerHash = Object.entries(doc.names!).find(([, n]) => n === "innerHolon")![0];
    expect(nameOf(innerHash), "not known before the flow is opened").toBeUndefined();
    expect(restoreDocument(doc, new Evaluator())).toBeNull();
    const outer = (doc.nodes as PrimitiveNodeType[]).find((n) => n.data.body.kind === "Composite")!;
    const opened = innerCanvas(outer, doc.nodes as PrimitiveNodeType[], doc.edges as Edge[], ev, knownNames());
    if (!opened.ok) throw new Error(opened.message);
    expect(opened.nodes.map((n) => (n.data as { name: string }).name)).toContain("innerHolon");
    // And saved again with the flow.
    expect(documentUnits([innerHash], ev).names).toEqual({ [innerHash]: "innerHolon" });
  });

  it("ask for what each one shows", () => {
    expect(derive("hello-api").caps).toEqual(["NetworkIngress"]);
    expect(derive("notes-api").caps).toEqual(['CollectionRead("notes")', 'CollectionWrite("notes")', "NetworkIngress"]);
    expect(derive("stripe-to-slack").caps).toEqual([
      "Clock",
      'HttpRequest("hooks.slack.com")',
      "NetworkIngress",
      'SecretRead("slack_webhook_path")',
      'SecretRead("stripe_webhook_secret")',
    ]);
    expect(derive("heartbeat").caps).toEqual([
      "Clock",
      'CollectionWrite("times")',
      'StateRead("beats")',
      'StateRead("first_beat")',
      'StateWrite("beats")',
      'StateWrite("first_beat")',
      'StateWrite("last_beat")',
    ]);
    expect(derive("approval").caps).toEqual(['Action("payment")', 'Await("paid")', 'ChannelRead("orders")', 'ChannelSend("orders")', "NetworkIngress", 'RunsAction("approval/payment")', 'StateWrite("last_order")']);
    expect(derive("refund-review").caps).toEqual(['Action("refund")', 'Await("reviewed")', "NetworkIngress", 'RunsAction("refund-review/refund")', 'StateWrite("last_refund")']);
    expect(derive("fetch-json").caps).toEqual(['HttpRequest("httpbin.org")', "NetworkIngress"]);
    expect(derive("sign-payload").caps).toEqual(["NetworkIngress", 'SecretRead("signing_key")']);
    expect(derive("likes").caps).toEqual(['CollectionRead("likes")', 'CollectionWrite("likes")', "NetworkIngress"]);
    expect(derive("marketplace").caps).toEqual(["Clock", 'CollectionRead("listings")', 'CollectionWrite("listings")', "NetworkIngress", 'SecretRead("publish_key")']);
  });

  it("carry their text, whose names land on the canvas's nodes for a deploy", () => {
    const sample = samples().find((s) => s.name === "idempotent")!;
    const ev = new Evaluator();
    const doc = buildSample(sample, ev);
    // The text pane opens on the text (tabs.ts seeds it from `source`).
    expect(doc.source).toBe(sample.text);
    // A deploy names the nodes as the text does (useDeployFlow.ts), by the canvas's own ids.
    const bindings = bindingsOf(doc.source!, { nodes: doc.nodes as PrimitiveNodeType[], edges: doc.edges as Edge[] }, ev)!;
    const ids = new Set((doc.nodes as PrimitiveNodeType[]).map((n) => n.id));
    for (const id of Object.keys(bindings)) expect(ids.has(id)).toBe(true);
    expect(Object.values(bindings)).toEqual(expect.arrayContaining(["key", "fingerprint", "stored", "prior", "replayed", "mismatch", "processed", "fresh", "result"]));
    // A text that isn't this canvas names nothing, rather than something wrong.
    expect(bindingsOf("flow other\nport 1\n\nroute GET /a (req) {\n  x = req.body\n  respond x\n}\n", { nodes: doc.nodes as PrimitiveNodeType[], edges: doc.edges as Edge[] }, ev)).toBeNull();
    expect(bindingsOf("not a flow", { nodes: doc.nodes as PrimitiveNodeType[], edges: doc.edges as Edge[] }, ev)).toBeNull();
  });

  it("are holon-author's, built by name", () => {
    expect(() => buildSample({ ...samples()[0], name: "nope" }, new Evaluator())).toThrow('no sample "nope"');
  });
});

describe("the palette", () => {
  it("has every primitive in the catalog, each in one group", () => {
    const placed = CATALOG_GROUPS.flatMap((g) => [...g.items]);
    expect([...catalog.keys()].filter((n) => placed.filter((p) => p === n).length !== 1)).toEqual([]);
    expect(placed.filter((n) => !catalog.has(n))).toEqual([]);
  });
});
