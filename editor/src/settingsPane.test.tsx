// The Settings pane of a deployed flow changes its deployment, never the flow's document
// (docs/L4s/one-deploy-plan.md, step 5): a change there is the tab's ask, set on the deployment by
// "apply now" or carried by the next deploy. A change to the document rewrites its text from the
// canvas, and a canvas that can't be written as text empties the text pane, so a control that
// reaches the document from here loses the person's text. The flow's own settings, which its text
// says and a save keeps, are the listed exceptions: taint and never_keep (its port is the
// deployment's, as its limits are). Every control the pane draws is a row, worked the way a
// person works it: one added later lands in the wrong list and fails here.

import { readFileSync } from "node:fs";
import { join } from "node:path";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import { initSync } from "../wasm/holon_wasm.js";
import { DeploySettings, type FlowSettings } from "./DeploySettings";
import { DialogProvider } from "./Dialog";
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

const deployment = {
  slug: "orders",
  unit: "ab".repeat(32),
  triggers: [],
  has_state: false,
  trigger_count: 0,
  error_count: 0,
  deployed_at_epoch_seconds: 0,
  // Worked as a person types after it (a 1), it is another port: 8081.
  port: 808,
  status: "running",
  session: 1,
  sessions: 1,
  requirements: { limits: { max_requests: 50 } },
  browsers: [],
} as unknown as DeploymentEntry;
const settings: FlowSettings = { port: "8080", taint: ["x-key"], never_keep: ["cvc"] };
// An action (agents may run it), state it reads (optional or not) and log lines (agents may read them).
const capabilities = ['Action("reset")', "HttpTrigger", 'StateRead("n")', 'Log("info")'];

/** The pane drawn for a deployed flow; what each control reached, by the setter it called. */
function draw() {
  const reached = { flow: 0, ask: 0 };
  host = document.createElement("div");
  document.body.appendChild(host);
  root = createRoot(host);
  act(() =>
    root!.render(
      <DialogProvider>
        <DeploySettings
          open
          settings={settings}
          setSettings={() => void reached.flow++}
          ask={null}
          setAsk={(_: DeploymentSettings | null) => void reached.ask++}
          deployment={deployment}
          slug="orders"
          secretNames={[]}
          capabilities={capabilities}
        />
      </DialogProvider>,
    ),
  );
  return { pane: host.querySelector(".hl-settings") as HTMLElement, reached };
}

/** A control's name as a person reads it: its own label, else the words before it. */
function nameOf(el: HTMLElement): string {
  const own = el.getAttribute("aria-label");
  if (own) return own;
  const wrapping = el.closest("label");
  if (wrapping && wrapping.textContent?.trim()) return wrapping.textContent.trim().replace(/\s+/g, " ");
  let before = el.previousElementSibling;
  if (!before) before = el.parentElement?.previousElementSibling ?? null;
  return before?.textContent?.trim().replace(/\s+/g, " ") ?? "?";
}

/** Work one control as a person does: tick a box, type into a field (and Enter), press a button. */
function work(el: HTMLElement) {
  act(() => {
    if (el instanceof HTMLInputElement && el.type === "checkbox") el.click();
    else if (el instanceof HTMLInputElement) {
      const set = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!;
      set.call(el, el.value === "" ? "k2" : `${el.value}1`);
      el.dispatchEvent(new Event("input", { bubbles: true }));
    } else el.click();
  });
  if (el instanceof HTMLInputElement && el.type !== "checkbox") act(() => void el.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true })));
}

// The flow's own: what its text says and a save keeps. Every other control changes the deployment.
const FLOWS_OWN = ["add a taint key", "stop keeping x-key out", "add a key it never keeps", "stop never keeping cvc"];
// Controls that change what is shown, not what is set.
const VIEW = ["hide defaults"];

describe("the Settings pane of a deployed flow", () => {
  it("changes the deployment from every control, and the flow's document only from the flow's own settings", () => {
    const { pane } = draw();
    // Its controls: inputs and the keys' remove buttons (the group heads and "apply now" are not settings).
    const controls = () => [...pane.querySelectorAll<HTMLElement>("input, button[aria-label^='stop '], button[aria-label$='all its actions']")].map(nameOf);
    const names = controls();
    expect(new Set(names).size, names.join(" | ")).toBe(names.length);
    const rows: [string, "flow" | "ask" | "view"][] = names.map((n) => [n, FLOWS_OWN.includes(n) ? "flow" : VIEW.includes(n) ? "view" : "ask"]);
    // Every control the deployment's settings have is among them.
    for (const want of ["web pages from", "agents may run reset", "agents may read its logs", "calls out per run"]) expect(names, want).toContain(want);
    expect(names.filter((n) => FLOWS_OWN.includes(n)).sort()).toEqual([...FLOWS_OWN].sort());
    for (const [name, goes] of rows) {
      act(() => root?.unmount());
      host?.remove();
      const fresh = draw();
      const el = [...fresh.pane.querySelectorAll<HTMLElement>("input, button[aria-label^='stop '], button[aria-label$='all its actions']")].find((e) => nameOf(e) === name)!;
      work(el);
      const got = fresh.reached.flow > 0 ? "flow" : fresh.reached.ask > 0 ? "ask" : "view";
      expect(got, `${name}: ${goes === "flow" ? "the flow's own" : goes === "view" ? "only what is shown" : "the deployment's, never the flow's document"}`).toBe(goes);
    }
  // A fresh pane drawn for each control: about 2 s alone, past 5 s on a loaded machine.
  }, 20_000);
});
