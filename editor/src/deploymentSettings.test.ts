// What a deploy from the browser sends of its deployment's settings (docs/L4s/one-deploy-plan.md):
// a deployment's settings are its own, kept by every deploy that doesn't change them. One table,
// every case through `deploySends`, the rule the editor's deploy and its review go by.

import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { initSync } from "../wasm/holon_wasm.js";
import { deploySends, differenceLines, differencesSaid, settingsChanges, settingsKey, textSettings } from "./deploymentSettings";
import type { DeploymentEntry, DeploymentSettings } from "./server";

initSync({ module: readFileSync(join(process.cwd(), "wasm", "holon_wasm_bg.wasm")) });

const entry = (s: DeploymentSettings): DeploymentEntry =>
  ({ slug: "orders", unit: "ab".repeat(32), triggers: [], has_state: false, trigger_count: 0, error_count: 0, deployed_at_epoch_seconds: 0, port: 8080, status: "running", session: 1, sessions: 1, ...s }) as DeploymentEntry;

describe("what a deploy sends of its deployment's settings", () => {
  const text = textSettings({ requirements: { limits: { run_budget_ms: 5000 }, optional: ['SecretRead("k")'] }, browsers: "https://shop.example" });
  const theirs: DeploymentSettings = { requirements: { limits: { run_budget_ms: 2000 }, agents: ["reset"] }, browsers: [], port: 8080 };
  const changed: DeploymentSettings = { requirements: { limits: { run_budget_ms: 3000 }, agents: ["reset"] }, browsers: [], port: 8080 };
  const moved: DeploymentSettings = { ...theirs, port: 8081 };
  const rows: [string, DeploymentEntry | undefined, DeploymentSettings | null, DeploymentSettings | undefined, DeploymentSettings][] = [
    ["a first deploy, untouched: what its text says", undefined, null, text, text],
    ["a first deploy, set in the pane: as set", undefined, changed, changed, changed],
    ["a redeploy, untouched: none, under the deployment's own", entry(theirs), null, undefined, theirs],
    ["a redeploy with a change made in the pane: the change", entry(theirs), changed, changed, changed],
    ["a redeploy with its port changed in the pane: the port with it", entry(theirs), moved, moved, moved],
  ];
  for (const [what, e, ask, sending, under] of rows) {
    it(what, () => {
      const got = deploySends(e, ask, text);
      expect(got.sending).toEqual(sending);
      expect(settingsKey(got.under)).toBe(settingsKey(under));
    });
  }

  it("reads a text's settings as a first deploy starts from them, and nothing else of it", () => {
    expect(text).toEqual({ requirements: { limits: { run_budget_ms: 5000 }, optional: ['SecretRead("k")'] }, browsers: ["https://shop.example"] });
    expect(textSettings(undefined)).toEqual({ requirements: {}, browsers: [] });
  });

  it("says what a change changes", () => {
    expect(settingsChanges(theirs, changed)).toEqual(["run budget, request (ms): 2000 → 3000"]);
    expect(settingsChanges(theirs, moved)).toEqual(["port: 8080 → 8081"]);
    expect(settingsChanges(theirs, { requirements: { agent_logs: true }, browsers: ["*"] })).toEqual([
      "run budget, request (ms): 2000 → the host's default",
      "agents may no longer run reset",
      "agents may read its log lines",
      "web pages from any site",
    ]);
  });

  it("tells settings apart by what they set, not how they are written", () => {
    expect(settingsKey({ requirements: { agents: ["b", "a"] }, browsers: ["y", "x"] })).toBe(settingsKey({ requirements: { agents: ["a", "b"], limits: {} }, browsers: ["x", "y"] }));
    expect(settingsKey({ requirements: {} })).not.toBe(settingsKey({ requirements: { agent_logs: true } }));
    expect(settingsKey(theirs)).not.toBe(settingsKey(moved));
  });
});

// Where a deployment differs from what its flow says is worked out by the server alone (floors.rs
// `differences`), and every way of deploying shows its lines as the server wrote them. If this
// fails, the browser words a difference its own way, and a person reads in the browser what the
// terminal, `holon deploy` and an agent don't.
describe("where a deployment differs from its flow, the browser shows the server's lines as they are", () => {
  // Lines no client could rebuild: whatever the server wrote is what is shown.
  const preview = {
    raised: ["request_timeout_ms raised from 35 s to 40 s, the flow's floor"],
    differences: [
      { name: "run_budget_ms", flow: "2 min", deployment: "1 min", reason: "it runs long", said: "server line one ⟨run_budget_ms⟩" },
      { name: "allowed_origins", flow: "https://a.example", deployment: "none", said: "server line two ⟨allowed_origins⟩" },
    ],
  };

  it("the deploy's question lists each line the server wrote, and nothing it didn't", () => {
    const lines = differenceLines(preview);
    const bullets = lines.filter((l) => l.startsWith("• ")).map((l) => l.slice(2));
    expect(bullets).toEqual([...preview.raised, ...preview.differences.map((d) => d.said)]);
    expect(differencesSaid(preview)).toEqual(preview.differences.map((d) => d.said));
    expect(differenceLines({})).toEqual([]);
    expect(differencesSaid(undefined)).toEqual([]);
  });

  it("no page of the editor words a difference itself", () => {
    const dir = join(process.cwd(), "src");
    // A sentence of the server's wording, built in a string on the page.
    const built = /[`"'][^`"']*\bthe flow says (?!of\b)/;
    const found = readdirSync(dir)
      .filter((f) => /\.(ts|tsx)$/.test(f) && !/\.test\.tsx?$/.test(f))
      .flatMap((f) => readFileSync(join(dir, f), "utf8").split("\n").map((line, i) => [f, i + 1, line] as const))
      .filter(([, , line]) => built.test(line))
      .map(([f, n]) => `${f}:${n}`);
    expect(found).toEqual([]);
  });
});
