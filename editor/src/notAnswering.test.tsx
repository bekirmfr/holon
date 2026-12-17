// A deployment that answers nothing says why, as the server says it (its `listen_error`: the flow,
// the plain cause, what to do), on every place the editor shows a deployment: the flows list, the
// flow's page, the run view, the canvas's bar and Approvals; and no place adds a cause of its own
// (a port taken, where there is no port). The server's side of the same promise, and the
// terminal's and the agents': crates/holon/src/tests/ports.rs.
//
// If it fails: someone looks at a flow that answers nothing and is told nothing, or told to free a
// port it doesn't have.

import { act, type ReactNode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import { approvalsOf, said } from "./approvals";
import { FlowToolbar } from "./CanvasPanels";
import { DialogProvider } from "./Dialog";
import { StatusTab } from "./FlowStatus";
import { FlowsPage } from "./FlowsPage";
import type { DeploymentEntry } from "./server";
import { BottomPane as RunPane } from "./ViewPanes";

vi.mock("./server", async (original) => ({
  ...(await original<typeof import("./server")>()),
  listFlows: async () => [],
  getSummary: async () => ({ deployments: [] }),
  getManifest: async () => ({ items: [], not_granted: [] }),
  getVersions: async () => [],
}));
vi.mock("./useFlowLog", () => ({ useFlowLog: () => ({ entries: [], chain: { head: "", breaks: [] }, tallies: {}, error: "" }) }));

/** What the server says of a deployment from before a deployment kept its port (deploy.rs
 *  `no_port_kept`). */
const LINE =
  "e was deployed by an older Holon, which kept no port for it, so its routes answer nothing: give it one with holon settings e --port N, or in its Settings, or deploy it again to take its flow's default";
/** Causes a place must not add of its own: true only of a port another holds. */
const NOT_ITS_CAUSE = ["free its port", "free the port", "port in use", "Requests sent to that port", "Stop what holds it"];

const entry = {
  slug: "e",
  unit: "aa",
  status: "running",
  session: 1,
  version: 1,
  deployed_at_epoch_seconds: 100,
  trigger_count: 0,
  error_count: 0,
  waiting: 0,
  port: null,
  triggers: [],
  listen_error: LINE,
} as unknown as DeploymentEntry;

beforeAll(() => {
  (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
});
let container: HTMLDivElement | null = null;
let root: Root | null = null;
afterEach(() => {
  act(() => root?.unmount());
  container?.remove();
  container = null;
});
async function mount(el: ReactNode): Promise<HTMLDivElement> {
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
  await act(async () => root!.render(<DialogProvider>{el}</DialogProvider>));
  return container;
}
const none = () => undefined;
/** The text a place shows, and the titles it gives on hover. */
const shown = (el: HTMLElement) => [el.textContent ?? "", ...[...el.querySelectorAll("[title]")].map((t) => t.getAttribute("title") ?? "")].join("\n");

describe("a deployment that answers nothing", () => {
  const places: [string, () => Promise<{ text: string; whole: boolean }>][] = [
    [
      "the flows list marks its row, the line on hover",
      async () => {
        const el = await mount(
          <FlowsPage deployments={[entry]} approvals={[]} error="" openTabs={[]} onOpen={none} onSwitch={none} onNew={none} navigate={none} onImport={() => null} exportOf={async () => ""} manifestOf={() => ({ items: [] })} />,
        );
        const chip = [...el.querySelectorAll(".hl-chip")].find((c) => c.textContent === "not answering");
        expect(chip?.getAttribute("title")).toBe(LINE);
        return { text: shown(el), whole: true };
      },
    ],
    [
      "the flow's page",
      async () => {
        const el = await mount(<StatusTab slug="e" entry={entry} navigate={none} manifestOf={() => ({ items: [] })} />);
        expect(el.textContent).toContain(`not answering: ${LINE}`);
        return { text: shown(el), whole: true };
      },
    ],
    [
      "the run view",
      async () => {
        const el = await mount(
          <RunPane slug="e" selected={null} onSelect={none} step={null} onStep={none} order={[]} nodes={[]} timings={new Map()} exchanges={[]} verdict={null} onPickNode={none} diagnosis={null} onShowNode={none} onFitToNodes={none} keys={false} listenError={LINE} />,
        );
        expect(el.textContent).toContain(`not answering: ${LINE}`);
        return { text: shown(el), whole: true };
      },
    ],
    [
      "the canvas's bar marks it, the line on hover",
      async () => {
        const el = await mount(
          <FlowToolbar
            mode="edit"
            canView
            onMode={none}
            panes={[]}
            flowName="e"
            saved
            dirty={false}
            entry={entry}
            navigate={none}
            edit={{ onFormat: none, onCheck: none, onSave: none, onDeploy: none, busy: false, outOfDate: false, waiting: null, startsNothing: false }}
            error=""
          />,
        );
        expect(el.textContent).toContain("not answering");
        return { text: shown(el), whole: true };
      },
    ],
    [
      "Approvals",
      async () => {
        const waits = approvalsOf([entry], []).map((a) => said(a, String));
        expect(waits).toContain(`to make it answer again: ${LINE}`);
        return { text: waits.join("\n"), whole: true };
      },
    ],
  ];
  for (const [place, show] of places) {
    it(`says why on ${place}, adding no cause of its own`, async () => {
      const { text, whole } = await show();
      if (whole) expect(text).toContain(LINE);
      for (const cause of NOT_ITS_CAUSE) expect(text, cause).not.toContain(cause);
    });
  }
});
