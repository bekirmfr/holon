// Guards: a line of the server's records that can't be read is said wherever the run log's state
// or a secret's history is, by one rule. Each place that reads the check's answer (the Overview's
// run log facts, the host card, the status bar, the note of Check now and of the palette's Check
// the run log) turns red for a line that can't be read, or a record that couldn't be read, as for
// a break, and says it as what it is: never "N breaks" for a line. Each view of a secret's history
// says, under its changes, the lines of the whole history that can't be read. Needed because the
// server says both (the check's `lists`, a secret history's `unreadable`), and a place that reads
// only breaks shows "intact" over a record it can't read. If it fails: the row names the place
// that doesn't say it, or says it as a break; say it through overview.ts's logSaid and listSaid
// (or SecretSaid.tsx's historyUnreadableSaid), never beside them.

import { act, type ReactNode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import { SecretRow } from "./DeploySettings";
import { DialogProvider } from "./Dialog";
import { checkRunLog, OverviewPage } from "./OverviewPage";
import { SecretsTable } from "./ResourceViews";
import { checkChains, getSecretHistory, getSummary, type ChainCheck, type ListCheck, type SecretInfo, type Summary } from "./server";
import { HostCard, StatusBar } from "./ui/Shell";

vi.mock("./server", async (original) => {
  const real = await original<typeof import("./server")>();
  return {
    ...real,
    mayI: vi.fn(async () => ({})),
    whoAmI: vi.fn(async () => ({ name: "ada", kind: "person", role: "admin", access_version: 1 })),
    getSummary: vi.fn(),
    checkChains: vi.fn(),
    getWarnings: vi.fn(async () => []),
    getActivity: vi.fn(async () => []),
    getSecretHistory: vi.fn(),
  };
});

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
const settle = async () => {
  for (let i = 0; i < 3; i++) await act(async () => new Promise((r) => setTimeout(r, 0)));
};
async function show(node: ReactNode) {
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
  await act(async () => root!.render(<DialogProvider armMs={0}>{node}</DialogProvider>));
  await settle();
}
async function click(b: Element | undefined) {
  expect(b, "the button that opens it").toBeTruthy();
  await act(async () => (b as HTMLElement).click());
  await settle();
}

const activity = (over: Partial<ListCheck> = {}): ListCheck => ({ list: "activity", lines: 120, unreadable: 0, key_missing: 0, ...over });
const history = (over: Partial<ListCheck> = {}): ListCheck => ({ list: "secrets history", lines: 40, unreadable: 0, key_missing: 0, ...over });
const checked = (lists: ListCheck[], breaks: ChainCheck["breaks"] = []): ChainCheck => ({ at_ms: 5, runs: 9, breaks, heads: [], lists });

/** What a check found; what the run log's state says of it, red or not, everywhere; and the
 *  sentence that says why. */
const CASES: { name: string; checked: ChainCheck; value: string; bad: boolean; sentence: string }[] = [
  { name: "every line names the one before, every record readable", checked: checked([activity(), history()]), value: "intact", bad: false, sentence: "" },
  {
    name: "two lines of the activity list can't be read, no break",
    checked: checked([activity({ unreadable: 2, key_missing: 1 }), history()]),
    value: "2 lines can't be read",
    bad: true,
    sentence: "2 lines of the activity list can't be read: 1 under a key this key file doesn't have, 1 changed or not written by this server.",
  },
  {
    name: "a break, and a line of the secrets' change history that can't be read",
    checked: checked([activity(), history({ unreadable: 1 })], [{ slug: "refunds", seq: 3 }]),
    value: "1 break, 1 line can't be read",
    bad: true,
    sentence: "1 line of the secrets' change history can't be read: 1 changed or not written by this server.",
  },
  {
    name: "the activity list couldn't be read at all",
    checked: checked([activity({ lines: 0, not_read: true }), history()]),
    value: "1 record couldn't be read",
    bad: true,
    sentence: "The activity list couldn't be read.",
  },
];

const summaryOf = (checked: ChainCheck): Summary => ({
  at_ms: 10,
  hours: 24,
  totals: { runs: 0, failed: 0, running: 1, paused: 0, stopped: 0 },
  deployments: [{ slug: "refunds", status: "running", runs: [0], failed: [0], p50_ms: null, last_ms: null, unrecorded: { runs: 0, failed: 0 }, on_record: 9, head: "a".repeat(64), breaks: [] }],
  latest: [],
  chain: { on_record: 9, breaks: 0, witness: null, checked },
});

const overview = () => <OverviewPage name="ada" admin={false} deployments={[]} approvals={[]} runs={[]} unread={{ deploys: "", runs: "", access: "" }} navigate={() => {}} onNew={() => {}} />;
/** The Overview's run log fact of that name: what it shows. */
const fact = (name: string) => [...container!.querySelectorAll('[aria-label="run log"] dt')].find((d) => d.textContent === name)?.nextElementSibling?.firstElementChild ?? null;
const said = (e: Element | null, bad: string) => ({ text: e?.textContent ?? "", bad: !!e?.classList.contains(bad), why: e?.getAttribute("title") ?? "" });

/** Each place that says the run log's state: what it shows, whether red, and why on hover. */
const PLACES: { place: string; read: () => Promise<{ text: string; bad: boolean; why: string }> }[] = [
  {
    place: "the Overview's run log",
    read: async () => {
      await show(overview());
      return said(fact("chain"), "hl-flow__bad");
    },
  },
  {
    place: "the host card",
    read: async () => {
      await show(<HostCard version="1.0.0" />);
      return said(container!.querySelector(".hl-host__log")?.lastElementChild ?? null, "hl-host__bad");
    },
  },
  {
    place: "the status bar",
    read: async () => {
      await show(<StatusBar route={{ kind: "overview" }} waiting={{ changes: 0, runs: 0 }} />);
      return said(container!.querySelector('[aria-label="status"] code')?.nextElementSibling ?? null, "hl-status__bad");
    },
  },
  {
    place: "the check's note",
    read: async () => {
      const notes: { text: string; tone?: string }[] = [];
      await checkRunLog((text, tone) => notes.push({ text, tone }));
      return { text: notes[0].text, bad: notes[0].tone === "bad", why: notes[0].text };
    },
  },
];

describe("the run log's state, with lines of the server's records that can't be read", () => {
  for (const { place, read } of PLACES)
    it.each(CASES.map((c) => [c.name, c] as const))(`${place}: %s`, async (_, c) => {
      vi.mocked(getSummary).mockResolvedValue(summaryOf(c.checked));
      vi.mocked(checkChains).mockResolvedValue(c.checked);
      const got = await read();
      expect(got.bad, "red, as for a break").toBe(c.bad);
      if (place !== "the check's note") expect(got.text).toBe(c.value);
      if (c.sentence) expect(got.why, "it says why").toContain(c.sentence);
      else expect(got.why).not.toMatch(/can't be read|couldn't be read/);
      if (c.checked.breaks.length === 0) expect(got.text, "never a break for a line").not.toMatch(/break/);
    });

  it.each(CASES.map((c) => [c.name, c] as const))("the Overview's facts: one per record, %s", async (_, c) => {
    vi.mocked(getSummary).mockResolvedValue(summaryOf(c.checked));
    await show(overview());
    for (const l of c.checked.lists!) {
      const called = l.list === "activity" ? "activity list" : "secrets' change history";
      const f = said(fact(called), "hl-flow__bad");
      const bad = !!l.not_read || l.unreadable > 0;
      expect(f.bad, called).toBe(bad);
      expect(f.text, called).toBe(l.not_read ? "couldn't be read" : l.unreadable ? `${l.unreadable} line${l.unreadable === 1 ? "" : "s"} can't be read` : "every line readable");
      expect(f.why, called).toBe(bad ? c.sentence : "");
    }
  });

  it("a check not shown the records (to one who doesn't view the host) has no fact of them", async () => {
    vi.mocked(getSummary).mockResolvedValue(summaryOf({ at_ms: 5, runs: 9, breaks: [], heads: [] }));
    await show(overview());
    expect(fact("activity list")).toBeNull();
    expect(fact("secrets' change history")).toBeNull();
    expect(fact("chain")?.textContent).toBe("intact");
  });
});

/** Each view of a secret's history, opened as a person opens it. */
const VIEWS: { view: string; open: () => Promise<void> }[] = [
  {
    view: "a server secret (Resources)",
    open: async () => {
      const secrets: SecretInfo[] = [{ name: "stripe_key", version: 2, source: "local", set_at: 1_700_000_000 }];
      await show(<SecretsTable secrets={secrets} grants={[]} known proposals={[]} bind={true} unbind={true} onSetNew={() => undefined} onWhere={() => undefined} onRemove={() => undefined} onChanged={() => undefined} />);
      await click(container!.querySelector('[aria-label="versions of stripe_key"]') ?? undefined);
    },
  },
  {
    view: "a deployment's secret (its settings)",
    open: async () => {
      await show(<SecretRow slug="refunds" name="stripe_key" info={{ name: "stripe_key", version: 2, source: "local", set_at: 1_700_000_000 }} envNames={[]} onChanged={() => {}} />);
      await click([...container!.querySelectorAll("button")].find((b) => b.textContent === "▸"));
    },
  },
];
const HISTORIES: { name: string; unreadable?: number; says: string }[] = [
  { name: "every line readable", says: "" },
  { name: "one line unreadable", unreadable: 1, says: "1 line of the secrets' change history can't be read, so which secret it is about can't be told." },
  { name: "three lines unreadable", unreadable: 3, says: "3 lines of the secrets' change history can't be read, so which secret each is about can't be told." },
];

describe("a secret's history, with lines of the secrets' change history that can't be read", () => {
  for (const { view, open } of VIEWS)
    it.each(HISTORIES.map((h) => [h.name, h] as const))(`${view}: %s`, async (_, h) => {
      vi.mocked(getSecretHistory).mockResolvedValue({
        versions: [{ version: 2, source: "local", set_at: 1_700_000_000, current: true }],
        events: [{ at: 1_700_000_000, name: "stripe_key", action: "set", version: 2 }],
        ...(h.unreadable ? { unreadable: h.unreadable } : {}),
      });
      await open();
      const text = container!.textContent ?? "";
      expect(text, "its history is open").toContain("current");
      if (h.says) expect(text).toContain(h.says);
      else expect(text).not.toMatch(/can't be read/);
    });
});
