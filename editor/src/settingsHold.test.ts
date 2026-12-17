// When a settings change holds, in the owner's three forms: none moves its port ("They hold from
// its next run, on the version it runs."), only its port ("It answers on port 8081 now, on the
// version it runs."), its port with others ("It answers on port 8081 now; the rest hold from its
// next run, on the version it runs."). The browser says it in two places, the change's dialog and
// the note after it, both from holon-author's `settings_hold` through the wasm, as `holon
// settings` and the terminal do (crates/holon/src/tests/settings_hold.rs).
//
// If it fails: someone moves a port and is told it holds from its next run, while it already
// answers on the new port and no longer on the old one.

import { readFileSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it, vi } from "vitest";
import { initSync } from "../wasm/holon_wasm.js";
import { applySettings } from "./deploymentSettings";
import { settingsHold } from "./holon";
import type { DeploymentSettings } from "./server";

vi.mock("./server", async (original) => ({
  ...(await original<typeof import("./server")>()),
  previewDeploy: vi.fn(async () => ({ needs_approval: [], sent: {} })),
  askSettings: vi.fn(async () => ({})),
}));
vi.mock("./can", async (original) => ({
  ...(await original<typeof import("./can")>()),
  canOn: vi.fn(async () => ({ may: () => true })),
}));

initSync({ module: readFileSync(join(process.cwd(), "wasm", "holon_wasm_bg.wasm")) });

const was: DeploymentSettings = { requirements: { limits: { max_requests: 50 } }, browsers: [], port: 8080 };

/** The dialog's question and the note after, for a change from `was` to `now`. */
async function said(now: DeploymentSettings): Promise<{ asked: string; note: string }> {
  let asked = "";
  const note = await applySettings("orders", "ab".repeat(32), was, now, {
    confirm: async (message: string) => {
      asked = message;
      return true;
    },
  });
  return { asked, note };
}

describe("when a settings change holds", () => {
  const rows: [string, DeploymentSettings, string][] = [
    ["none moves its port", { ...was, requirements: { limits: { max_requests: 80 } } }, settingsHold(undefined, false)],
    ["only its port", { ...was, port: 8081 }, settingsHold(8081, false)],
    ["its port with others", { ...was, port: 8081, requirements: { limits: { max_requests: 80 } } }, settingsHold(8081, true)],
  ];
  it("is the owner's three forms", () => {
    expect(rows.map(([, , holds]) => holds)).toEqual([
      "They hold from its next run, on the version it runs.",
      "It answers on port 8081 now, on the version it runs.",
      "It answers on port 8081 now; the rest hold from its next run, on the version it runs.",
    ]);
  });
  for (const [name, now, holds] of rows) {
    it(`${name}: said alike in the dialog and the note after`, async () => {
      const { asked, note } = await said(now);
      expect(asked.split("\n"), "the dialog").toContain(holds);
      expect(note, "the note after").toBe(`Changed. ${holds}`);
    });
  }
});
