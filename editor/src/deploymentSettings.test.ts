// What a deploy from the browser sends of its deployment's settings (docs/L4s/one-deploy-plan.md):
// a deployment's settings are its own, kept by every deploy that doesn't change them. One table,
// every case through `deploySends`, the rule the editor's deploy and its review go by.

import { readFileSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { initSync } from "../wasm/holon_wasm.js";
import { deploySends, settingsChanges, settingsKey, textBeside, textSettings } from "./deploymentSettings";
import type { DeploymentEntry, DeploymentSettings } from "./server";

initSync({ module: readFileSync(join(process.cwd(), "wasm", "holon_wasm_bg.wasm")) });

const entry = (s: DeploymentSettings): DeploymentEntry =>
  ({ slug: "orders", unit: "ab".repeat(32), triggers: [], has_state: false, trigger_count: 0, error_count: 0, deployed_at_epoch_seconds: 0, port: 8080, status: "running", session: 1, sessions: 1, ...s }) as DeploymentEntry;

describe("what a deploy sends of its deployment's settings", () => {
  const text = textSettings({ requirements: { limits: { run_budget_ms: 5000 }, optional: ['SecretRead("k")'] }, browsers: "https://shop.example" });
  const theirs: DeploymentSettings = { requirements: { limits: { run_budget_ms: 2000 }, agents: ["reset"] }, browsers: [] };
  const changed: DeploymentSettings = { requirements: { limits: { run_budget_ms: 3000 }, agents: ["reset"] }, browsers: [] };
  const rows: [string, DeploymentEntry | undefined, DeploymentSettings | null, DeploymentSettings | undefined, DeploymentSettings][] = [
    ["a first deploy, untouched: what its text says", undefined, null, text, text],
    ["a first deploy, set in the pane: as set", undefined, changed, changed, changed],
    ["a redeploy, untouched: none, under the deployment's own", entry(theirs), null, undefined, theirs],
    ["a redeploy with a change made in the pane: the change", entry(theirs), changed, changed, changed],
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

  it("says what a change changes, and where the text says otherwise than the deployment", () => {
    expect(settingsChanges(theirs, changed)).toEqual(["run budget, request (ms): 2000 → 3000"]);
    expect(settingsChanges(theirs, { requirements: { agent_logs: true }, browsers: ["*"] })).toEqual([
      "run budget, request (ms): 2000 → the host's default",
      "agents may no longer run reset",
      "agents may read its log lines",
      "web pages from any site",
    ]);
    expect(textBeside(text, theirs)).toEqual([
      "run budget, request (ms): the flow says 5000; this deployment gives 2000",
      expect.stringContaining("the flow says optional; this deployment requires it"),
      "web pages: the flow says https://shop.example; this deployment answers none",
    ]);
    expect(textBeside(theirs, theirs)).toEqual([]);
  });

  it("tells settings apart by what they set, not how they are written", () => {
    expect(settingsKey({ requirements: { agents: ["b", "a"] }, browsers: ["y", "x"] })).toBe(settingsKey({ requirements: { agents: ["a", "b"], limits: {} }, browsers: ["x", "y"] }));
    expect(settingsKey({ requirements: {} })).not.toBe(settingsKey({ requirements: { agent_logs: true } }));
  });
});
