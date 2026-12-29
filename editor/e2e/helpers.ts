// What the tests do through the editor's shell, in one place: going to a page, opening a sample,
// deploying through the consent screen, viewing runs. When the shell changes (its nav, its
// pages), these change, and the tests that use them don't.

import type { Locator, Page } from "@playwright/test";
import { expect, SAMPLE_SHIFT, WAITS } from "./fixtures";

/** The pages the side nav goes to (ui/Shell.tsx), and "new" for its new flow. */
export type MenuPage = "flows" | "library" | "docs" | "resources" | "people" | "policy" | "new";

/** The nav's entry for `name`. */
export function menuEntry(page: Page, name: MenuPage): Locator {
  const nav = page.getByRole("navigation", { name: "main" });
  if (name === "new") return nav.getByRole("button", { name: "new flow" });
  const label = { flows: "Flows", library: "Library", docs: "Docs", resources: "Resources", people: "People and access", policy: "Policy" }[name];
  return nav.getByRole("link", { name: label, exact: true });
}

/** Replace the whole text in the code pane `content` (its `.cm-content`) at once, as a paste does.
 *  Waits for the pane to take edits first: while the canvas is being written as code (the pane
 *  says "Updating the code…": a new flow, a sample just opened, a canvas just changed) the code
 *  takes none, by design (useTextPane.ts, `older`), and what is pasted then is not taken. */
export async function replaceText(content: Locator, text: string) {
  await expect(content).not.toHaveAttribute("aria-readonly", "true");
  await content.click();
  await content.page().keyboard.press("Control+A");
  await content.page().keyboard.insertText(text);
}

/** Fit the flow's canvas to the whole flow, as a person does to see all of it (its Fit View
 *  button). The canvas draws only the nodes in view (`onlyRenderVisibleElements`): a node off
 *  screen is not on the page until it comes into view. */
export async function fitCanvas(page: Page) {
  await page.locator(".hl-canvas__flow > .react-flow").getByRole("button", { name: "Fit View" }).dispatchEvent("click");
}

/** The nodes written as `written` in the flow's text brought into the canvas's view, as a person
 *  does: the text's cursor put just after the first `written` (the canvas brings what the cursor
 *  picks into view, App.tsx's bringIntoView). The canvas draws only the nodes in view, and a flow
 *  too large to fit at its smallest zoom is fitted from its start (`fitCanvas`), so a node past
 *  the first screen is on the page only once it comes into view. The text pane is opened for it
 *  when it is closed, and closed again; it too draws only the lines in view, so it is scrolled
 *  from its top until the line is there. Polled: a text just typed is linked once it compiles. */
export async function bringIntoView(page: Page, written: string, node: Locator) {
  if ((await node.count()) > 0) return;
  const canvas = page.locator(".hl-canvas");
  const off = canvas.getByRole("button", { name: "text off" });
  const closed = (await off.count()) > 0;
  if (closed) await off.dispatchEvent("click");
  const text = page.getByRole("region", { name: "Text" });
  const scroller = text.locator(".cm-scroller");
  const line = text.locator(".cm-line", { hasText: written }).first();
  await expect(async () => {
    await scroller.evaluate((el) => el.scrollTo(0, 0));
    for (let k = 0; k < 80 && (await line.count()) === 0; k++) await scroller.evaluate((el) => el.scrollBy(0, el.clientHeight / 2));
    await line.click();
    const said = (await line.textContent()) ?? "";
    await page.keyboard.press("End");
    for (let k = said.length - said.indexOf(written) - written.length; k > 0; k--) await page.keyboard.press("ArrowLeft");
    await expect(node).not.toHaveCount(0, { timeout: 2_000 });
  }).toPass({ timeout: 20_000 });
  if (closed) await canvas.getByRole("button", { name: "text on" }).dispatchEvent("click");
}

/** The side nav's entry `label` ("Flows", "Getting started"…): the page shown is its
 *  `aria-current`. */
export function navLink(page: Page, label: string): Locator {
  return page.getByRole("navigation", { name: "main" }).getByRole("link", { name: label, exact: true });
}

/** Resources' tab `label` (Databases, Folders, Mail, Feeds, Secrets, Host and storage, Who may touch what), from Resources. */
export async function resourcesTab(page: Page, label: string): Promise<void> {
  const tabs = page.getByRole("navigation", { name: "resources tabs" });
  await tabs.getByRole("link", { name: label, exact: true }).click();
  await expect(tabs.getByRole("link", { name: label, exact: true })).toHaveAttribute("aria-current", "page");
}

/** People and access's tab `label` (People, Agents and tokens, Groups, Roles, Bindings, History, Signing in), from People and access. */
export async function peopleTab(page: Page, label: string): Promise<void> {
  const tabs = page.getByRole("navigation", { name: "people tabs" });
  await tabs.getByRole("link", { name: label, exact: true }).click();
  await expect(tabs.getByRole("link", { name: label, exact: true })).toHaveAttribute("aria-current", "page");
}

/** Go to `name` from the side nav, as a person would. */
export async function gotoPage(page: Page, name: MenuPage) {
  await menuEntry(page, name).click();
}

/** Open the sample titled `title` from the Library's samples: an unsaved copy in a tab of its
 *  own. From a fresh load of the editor unless `reload` is false: then from the Library of the
 *  editor as it is (faster, and its other tabs stay open). */
export async function openSample(page: Page, title: string, reload = true) {
  if (reload) await page.goto("/#library.samples");
  else await gotoPage(page, "library");
  await page.getByRole("region", { name: "samples" }).getByRole("button", { name: `open ${title}`, exact: true }).click();
  await expect(page.locator(".hl-tab--active")).toBeVisible();
}

/** A new untitled draft from the menu, once its tab is the one shown. New opens the tab a render
 *  after the click (App.tsx's pendingNew), so a step taken at once can act on the tab shown before
 *  it: a click on its canvas level acts on that tab's, not the draft's. The draft is the tab
 *  shown, untitled, and with the tab bar shown before it, one tab more than there was. */
export async function newFlow(page: Page) {
  const tabs = page.getByRole("tablist", { name: "open tabs" }).locator(".hl-tab:not(.hl-tab--home)");
  const before = await tabs.count();
  await gotoPage(page, "new");
  if (before > 0) await expect(tabs).toHaveCount(before + 1);
  await expect(page.locator(".hl-tab--active")).toContainText("untitled");
}

/** The canvas at its Nodes level, the nodes the flow runs (web-console-L4.md §5.2): where a flow
 *  opens, unless this browser kept another level for it. Pressed as such: beside the text and the
 *  Inspector at the tests' width, the canvas's head can lie under another pane's edge. */
export async function nodesLevel(page: Page) {
  const nodes = page.locator(".hl-canvas").getByRole("group", { name: "canvas level" }).getByRole("button", { name: "Nodes", exact: true });
  await nodes.dispatchEvent("click");
  await expect(nodes).toHaveAttribute("aria-pressed", "true");
}

/** The canvas at its Statements, a read-only view of the nodes: the statement graph of its text.
 *  Pressed as `nodesLevel` presses. */
export async function statementsLevel(page: Page) {
  const statements = page.locator(".hl-canvas").getByRole("group", { name: "read-only views" }).getByRole("button", { name: "Statements", exact: true });
  await statements.dispatchEvent("click");
  await expect(statements).toHaveAttribute("aria-pressed", "true");
}

/** The Flows page's row of the flow `name`, saved or deployed. */
export function flowRow(page: Page, name: string): Locator {
  return page.getByRole("region", { name: "flows" }).getByRole("row").filter({ has: page.getByRole("link", { name, exact: true }) });
}

/** Wait until `locator` stops moving: its box the same over two reads 100 ms apart. An overlay
 *  fits its view again a moment after it opens (CompositeOverlay.tsx, 240 ms then 200 ms of
 *  animation), and a drag begun meanwhile aims at where a handle a few pixels wide was, and
 *  misses it. */
export async function still(locator: Locator) {
  let last = "";
  await expect
    .poll(
      async () => {
        const now = JSON.stringify(await locator.boundingBox());
        const same = now === last;
        last = now;
        return same;
      },
      { intervals: [100], timeout: 5_000 },
    )
    .toBe(true);
}

/** The deployment settings: the bottom pane's Settings tab, in Edit. */
export function deploySettings(page: Page): Locator {
  return page.getByRole("tabpanel", { name: "Deployment settings" });
}

/** Show the deployment settings: the bottom pane (shown if hidden), on its Settings tab. */
export async function openDeployPanel(page: Page) {
  const panel = deploySettings(page);
  if (!(await panel.isVisible())) {
    const off = page.locator(".hl-canvas").getByRole("button", { name: "open the bottom pane" });
    if (await off.isVisible()) await off.dispatchEvent("click");
    await page.getByRole("region", { name: "bottom" }).getByRole("tab", { name: "Settings" }).dispatchEvent("click");
    await panel.waitFor({ state: "visible", timeout: 5_000 });
  }
}

/** Deploy the open flow through its deployment settings and the consent screen, and whatever
 *  else `set` sets in the panel. A first deploy's port is the flow's moved up by `by` (the slot's
 *  SAMPLE_SHIFT, ports.mjs); a deployment there already keeps its port, which the deploy that made
 *  it moved (moving it again on every deploy would walk it up into other slots' ports). `{ at }`
 *  sets the port outright, either way. Answers the port it serves on (null for a flow without
 *  routes). */
export async function deploy(page: Page, by: number | { at: number } = SAMPLE_SHIFT, set?: (settings: Locator) => Promise<void>): Promise<number | null> {
  await openDeployPanel(page);
  const settings = deploySettings(page);
  const portField = settings.getByRole("textbox").first();
  const given = Number(await portField.inputValue());
  // The deployed pane's port field (DeploySettings.tsx) is the deployment's own.
  const kept = await settings.getByTitle(/kept by every deploy/).isVisible();
  const port = typeof by === "object" ? by.at : Number.isInteger(given) && given > 0 ? given + (kept ? 0 : by) : null;
  if (port && port !== given) await portField.fill(String(port));
  if (set) await set(settings);
  const deployBtn = page.locator(".hl-canvas").getByRole("button", { name: /^(deploy|update)/ });
  // Enabled once the editor has read what the person may do (WAITS.read).
  await expect(deployBtn).toBeEnabled({ timeout: WAITS.read });
  await deployBtn.dispatchEvent("click");
  // Wait for the server's answer to the deploy, which comes once the flow listens on its port
  // (http.rs syncs the listeners first). The tab's "deployed" can't say so: it shows as soon as a
  // deployment of that name exists, so on a redeploy that moves the port it is there at once.
  const deployed = page.waitForResponse((r) => r.request().method() === "POST" && new URL(r.url()).pathname === "/deploy");
  await page.getByRole("dialog").getByRole("button", { name: /^(Approve and deploy|Deploy|Update)$/ }).click();
  expect((await deployed).status()).toBe(200);
  await expect(page.locator(".hl-tab--active")).toContainText("deployed", { timeout: 30_000 });
  return port;
}

/** Wait until text typed into the Text pane has compiled: its deployment settings then say its
 *  port. */
export async function settingsSayPort(page: Page, port: string) {
  await openDeployPanel(page);
  const settings = deploySettings(page);
  await expect(settings.getByRole("textbox").first()).toHaveValue(port, { timeout: 15_000 });
}

/** Drop the palette entry `entry` (a primitive's name, or `flow:<name>` for a saved flow) on the
 *  canvas, as dragging it from the palette does: with the palette's own drag data, so it can't
 *  pick up a neighbouring row. It lands a quarter of the way in (300 by 200 at most), so the whole
 *  node is on the canvas however narrow the panes beside it leave it: one dropped past its edge
 *  can be clicked only by scrolling the canvas, which React Flow scrolls back, and on a slow
 *  runner the click never lands. */
export async function dropFromPalette(page: Page, entry: string) {
  const flow = page.locator(".hl-canvas__flow > .react-flow");
  const box = (await flow.boundingBox())!;
  const dataTransfer = await page.evaluateHandle((name) => {
    const d = new DataTransfer();
    d.setData("application/holon-primitive", name);
    return d;
  }, entry);
  await flow.dispatchEvent("drop", { dataTransfer, clientX: box.x + Math.min(300, box.width / 4), clientY: box.y + Math.min(200, box.height / 4) });
}

/** What a mark of the text pane covers (`.hl-text__mark`, `__dim`, `__step`), one string per
 *  range, in the text's order. One range can be drawn in several pieces: where another mark covers
 *  the same text (the step and the node picked, both on the route's `post("/calc"`), CodeMirror
 *  nests them one way over one token and the other way over the next, and which it draws changes
 *  from run to run. Pieces with no text between them are one range, so a test reads what is
 *  marked, never how many pieces it is drawn in. Poll it: `expect.poll(() => marked(…)).toEqual(…)`. */
export async function marked(pane: Locator, cls: "mark" | "dim" | "step"): Promise<string[]> {
  return pane.locator(`.hl-text__${cls}`).evaluateAll((pieces) => {
    const ranges: string[] = [];
    let last: Element | null = null;
    for (const p of pieces) {
      const between = document.createRange();
      if (last) {
        between.setStartAfter(last);
        between.setEndBefore(p);
      }
      const joined = last !== null && last.closest(".cm-line") === p.closest(".cm-line") && between.toString() === "";
      if (joined) ranges[ranges.length - 1] += p.textContent ?? "";
      else ranges.push(p.textContent ?? "");
      last = p;
    }
    return ranges;
  });
}

/** View mode on the active tab, with the newest run selected (the log follows it live). */
export async function viewNewestRun(page: Page) {
  await page.locator(".hl-canvas").getByRole("button", { name: "view", exact: true }).dispatchEvent("click");
  await expect(page.locator(".hl-view__bottom")).toContainText("the run gives what its record says");
}

/** What the editor says once, in the corner (ui/Toast.tsx): saved, updated, not saved. */
export function notices(page: Page): Locator {
  return page.getByRole("region", { name: "notices" });
}

/** That a save went through: the notices say "saved <time>", and none says "not saved". A check
 *  for "saved" alone passes on "not saved: …" too, so a refused save went unseen until a later step
 *  failed for another reason (#161). */
export async function expectSaved(page: Page): Promise<void> {
  await expect(notices(page)).toContainText(/(^|[^\w])saved \d/);
  await expect(notices(page)).not.toContainText("not saved");
}

/** Answer the question open in the page with `key` (Enter, or an answer's letter), once it takes
 *  an answer. A question waits a moment after it shows, and after each key pressed while it waits,
 *  its answers disabled till then (Dialog.tsx's ARM_MS): the Enter or the letter someone was
 *  typing for the page can't answer it. A click waits for that by itself; a key pressed does not,
 *  so a key that answers goes through here (Escape, a no, is taken at once). */
export async function answer(page: Page, key: string) {
  await expect(page.locator('[aria-modal="true"] button[aria-disabled="true"]')).toHaveCount(0);
  await page.keyboard.press(key);
}

/** Answer the question open in the page with Enter, once it takes an answer (`answer`). */
export async function enter(page: Page) {
  await answer(page, "Enter");
}

/** That `holon verify` checked an export (it exited 0: `execFileSync` throws on any other code)
 * and said so: its report ends on `ok`. A flow whose runs call out is said to, in the summary and
 * once more after the `ok`, as the last line: the answers the calls got are the record's say-so,
 * held by the chain (R61). The runs are named as the report names them: `run 4`, `runs 3 and 5`,
 * `14 runs (1, 2, …)`. */
export function expectVerified(said: string, { calledOut }: { calledOut: boolean }): void {
  const lines = said.trim().split("\n");
  const runs = String.raw`(?:run \d+|runs (?:\d+, )*\d+ and \d+|\d+ runs \((?:\d+, )+…\))`;
  if (calledOut) {
    expect(said).toMatch(new RegExp(String.raw`^  ${runs} called out: the answer each call got is taken as recorded, held by the chain alone \(and a witnessed head\)$`, "m"));
    expect(lines.pop()).toMatch(new RegExp(String.raw`^  \(${runs} called out: the answers the calls got are the record's say-so, held by the chain\)$`));
  } else {
    expect(said).not.toContain("called out");
  }
  expect(lines.pop()).toBe("ok");
}
