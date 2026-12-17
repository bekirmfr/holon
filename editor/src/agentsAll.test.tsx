// Tick all and untick all, in a deployed flow's Settings pane: the actions its flow has now,
// ticked or unticked at once, as if each box were (settingscmd.rs `AgentsAll`, the same rule as
// `holon settings`, the terminal and the agents' tool): an action named that the flow no longer
// has is dropped, and one a later version adds stays unticked. What the change then says is said
// as every place says it (holon-author's `agents_changed`, `asks_grouped`, through the wasm), so a
// change of many actions reads as one line, not a line an action.
//
// If it fails: someone ticks all and an agent may run an action no one ticked, or sees 120 lines
// for one click. The server's side is held by crates/holon/src/tests/agents_all.rs.

import { readFileSync } from "node:fs";
import { join } from "node:path";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import { initSync } from "../wasm/holon_wasm.js";
import { DeploySettings, type FlowSettings } from "./DeploySettings";
import { actionsOf, settingsChanges } from "./deploymentSettings";
import { DialogProvider } from "./Dialog";
import { asksGrouped } from "./holon";
import type { DeploymentEntry, DeploymentSettings } from "./server";

vi.mock("./server", async (original) => ({
  ...(await original<typeof import("./server")>()),
  getPermissions: vi.fn(() => new Promise(() => {})),
  listSecrets: vi.fn(() => new Promise(() => {})),
  getEnvSecretNames: vi.fn(() => new Promise(() => {})),
  mayI: vi.fn(() => new Promise(() => {})),
  listOwned: vi.fn(() => new Promise(() => {})),
  whoAmI: vi.fn(() => new Promise(() => {})),
}));

initSync({ module: readFileSync(join(process.cwd(), "wasm", "holon_wasm_bg.wasm")) });

beforeAll(() => {
  (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
});

let root: Root | null = null;
let host: HTMLDivElement | null = null;
afterEach(() => {
  act(() => root?.unmount());
  host?.remove();
  root = null;
  host = null;
});

// Agents may run a, and gone, an action its flow no longer has.
const deployment = {
  slug: "many",
  unit: "ab".repeat(32),
  triggers: ["action a", "action b", "action c"],
  has_state: false,
  trigger_count: 3,
  error_count: 0,
  deployed_at_epoch_seconds: 0,
  status: "running",
  session: 1,
  sessions: 1,
  requirements: { agents: ["a", "gone"] },
  browsers: [],
} as unknown as DeploymentEntry;
const settings: FlowSettings = { port: "8080" };
const capabilities = ['Action("a")', 'Action("b")', 'Action("c")'];

/** The pane drawn for the deployed flow, the button named `name` pressed: what it asked. */
function pressed(name: string): DeploymentSettings | null | undefined {
  let asked: DeploymentSettings | null | undefined;
  host = document.createElement("div");
  document.body.appendChild(host);
  root = createRoot(host);
  act(() =>
    root!.render(
      <DialogProvider>
        <DeploySettings open settings={settings} setSettings={() => {}} ask={null} setAsk={(a: DeploymentSettings | null) => void (asked = a)} deployment={deployment} slug="many" secretNames={[]} capabilities={capabilities} />
      </DialogProvider>,
    ),
  );
  const button = host.querySelector<HTMLButtonElement>(`button[aria-label="${name}"]`);
  expect(button, name).not.toBeNull();
  act(() => button!.click());
  return asked;
}

describe("tick all and untick all", () => {
  it("tick all asks for every action the flow has now, and no other", () => {
    expect(pressed("tick all its actions")?.requirements?.agents).toEqual(["a", "b", "c"]);
  });

  it("untick all asks for none", () => {
    const asked = pressed("untick all its actions");
    expect(asked, "a change asked").toBeTruthy();
    expect(asked?.requirements?.agents).toBeUndefined();
  });

  it("a change of many actions is said as one line, and what it asks for as one line", () => {
    const actions = actionsOf(deployment);
    expect(actions).toEqual(["a", "b", "c"]);
    const was = { requirements: {} };
    expect(settingsChanges(was, { requirements: { agents: ["a", "c"] } }, actions)).toEqual(["agents may run: none of its actions → all 3 of its actions except b"]);
    expect(settingsChanges(was, { requirements: { agents: ["a", "b", "c"] } }, actions)).toEqual(["agents may run: none of its actions → all 3 of its actions"]);
    // One action, by its name, as before.
    expect(settingsChanges(was, { requirements: { agents: ["b"] } }, actions)).toEqual(["agents may run b"]);
    expect(asksGrouped(['AgentRuns("a")', 'AgentRuns("c")', 'StateRead("n")'])).toEqual(["let agents run the 2 actions above", 'StateRead("n")']);
    expect(asksGrouped(['AgentRuns("a")'])).toEqual(['AgentRuns("a")']);
  });
});
