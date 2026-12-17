// An edit the code pane does not take, because it is read only, is told, whichever way it came;
// an edit it takes is not.
//
// Guards: every way an edit reaches the pane (what the browser hands it: typing, Enter, a paste, a
// cut, a drop, its own undo and redo; the pane's own keys: Backspace, Delete, Tab, undo, redo;
// Format) is told to `onDropped` while the pane is read only, and the text stays as it was; the
// same ways while it takes edits, and what is no edit while it is read only (a key that moves the
// cursor, an undo with nothing to undo), tell nothing.
//
// Why: read only, CodeMirror drops each of these without a word; a paste in the moment after a
// flow opened (the code being written from the graph) was lost, and nothing said so (the owner's,
// 2026-12-13: "Yes, say it"). useTextPane says it (textLock.test.tsx holds where and how long).
//
// If it fails: some way of editing is lost while the code is updated, and the person is not told.

import { readFileSync } from "node:fs";
import { join } from "node:path";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeAll, describe, expect, it } from "vitest";
import { EditorView } from "@codemirror/view";
import { isolateHistory, redoDepth, undo, undoDepth } from "@codemirror/commands";
import { initSync } from "../wasm/holon_wasm.js";
import { askText, TextPane } from "./TextPane";

initSync({ module: readFileSync(join(process.cwd(), "wasm", "holon_wasm_bg.wasm")) });

beforeAll(() => {
  (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
  // CodeMirror measures text; jsdom lays nothing out.
  const none = () => ({ length: 0, item: () => null, [Symbol.iterator]: [][Symbol.iterator] }) as unknown as DOMRectList;
  Range.prototype.getClientRects = none;
  Range.prototype.getBoundingClientRect = () => new DOMRect();
});

const TEXT = 'import { flow, route } from "holon"\n\nflow("hello-api", { deployment: { port: 8101 } })\n\nroute.get("/hello/:name", (req) => {\n  return `Hello, ${req.params.name}`\n})\n';

let root: Root | null = null;
afterEach(() => {
  act(() => root?.unmount());
  root = null;
});

/** An event of `type` on the pane's content, with `props` as its own (what jsdom's events lack). */
function fire(view: EditorView, type: string, props: Record<string, unknown> = {}, make: (type: string) => Event = (t) => new Event(t, { bubbles: true, cancelable: true })) {
  const e = make(type);
  for (const [k, v] of Object.entries(props)) Object.defineProperty(e, k, { value: v });
  view.contentDOM.dispatchEvent(e);
}
const key = (view: EditorView, k: string, mods: { ctrlKey?: boolean; shiftKey?: boolean } = {}) =>
  view.contentDOM.dispatchEvent(new KeyboardEvent("keydown", { key: k, bubbles: true, cancelable: true, ...mods }));
const input = (inputType: string, data: string | null = null) => (view: EditorView) => fire(view, "beforeinput", { inputType, data }, (t) => new InputEvent(t, { bubbles: true, cancelable: true }));
const clipboard = (text: string) => ({ getData: (t: string) => (t === "text/plain" ? text : ""), setData: () => undefined, clearData: () => undefined });

/** Every way an edit reaches the pane. `edits`: a key the pane's own command takes, the text
 *  changed when it takes edits (the others are the browser's to apply, which jsdom does not). */
const WAYS: [string, (view: EditorView) => void, boolean][] = [
  ["a key typed", input("insertText", "x"), false],
  ["Enter, as the browser hands it", input("insertLineBreak"), false],
  ["a deletion, as the browser hands it", input("deleteContentBackward"), false],
  ["the browser's own undo (its menu)", input("historyUndo"), false],
  ["the browser's own redo", input("historyRedo"), false],
  ["text put in by the system (a dictation, an autocorrect)", input("insertReplacementText", "y"), false],
  ["a paste", (v) => fire(v, "paste", { clipboardData: clipboard("pasted") }), false],
  ["a cut", (v) => fire(v, "cut", { clipboardData: clipboard("") }), false],
  ["a drop", (v) => fire(v, "drop", { dataTransfer: { files: [], getData: () => "dropped", setData: () => undefined }, clientX: 0, clientY: 0 }), false],
  ["Backspace", (v) => key(v, "Backspace"), true],
  ["Delete", (v) => key(v, "Delete"), true],
  ["Enter", (v) => key(v, "Enter"), true],
  ["Tab", (v) => key(v, "Tab"), true],
  ["undo (Ctrl+Z)", (v) => key(v, "z", { ctrlKey: true }), true],
  ["redo (Ctrl+Y)", (v) => key(v, "y", { ctrlKey: true }), true],
  ["redo (Ctrl+Shift+Z)", (v) => key(v, "z", { ctrlKey: true, shiftKey: true }), true],
  ["Format (the bar's, the palette's)", () => void askText({ do: "format" }), false],
];

/** The pane on TEXT, with one edit undone and one to undo (so undo and redo each have one to
 *  make), the cursor inside a line; then read only or not. */
function pane(readOnly: boolean) {
  const told: string[] = [];
  const host = document.createElement("div");
  document.body.append(host);
  root = createRoot(host);
  const render = (ro: boolean) =>
    act(() =>
      root!.render(<TextPane text={TEXT} readOnly={ro} onEdit={() => undefined} onCursor={() => undefined} onDropped={() => told.push("dropped")} status="" width={400} onWidth={() => undefined} onClose={() => undefined} />),
    );
  render(false);
  const view = EditorView.findFromDOM(host.querySelector<HTMLElement>(".cm-editor")!)!;
  act(() => {
    view.dispatch({ changes: { from: 0, insert: "// one\n" }, userEvent: "input.type", annotations: isolateHistory.of("full") });
    view.dispatch({ changes: { from: 0, insert: "// two\n" }, userEvent: "input.type", annotations: isolateHistory.of("full") });
    undo(view);
    view.dispatch({ selection: { anchor: view.state.doc.line(4).from + 4 } });
    view.focus();
  });
  expect(undoDepth(view.state)).toBeGreaterThan(0);
  expect(redoDepth(view.state)).toBeGreaterThan(0);
  render(readOnly);
  expect(view.state.readOnly).toBe(readOnly);
  return { view, told };
}

describe("an edit the pane does not take is told; one it takes is not", () => {
  for (const [how, way, edits] of WAYS) {
    it(`${how}: read only, it is told and the text stays; taking edits, nothing is told`, () => {
      const locked = pane(true);
      const before = locked.view.state.doc.toString();
      act(() => way(locked.view));
      expect(locked.told.length).toBeGreaterThan(0);
      expect(locked.view.state.doc.toString()).toBe(before);
      act(() => root!.unmount());

      const open = pane(false);
      const was = open.view.state.doc.toString();
      act(() => way(open.view));
      expect(open.told).toEqual([]);
      if (edits) expect(open.view.state.doc.toString()).not.toBe(was);
    });
  }

  it("what is no edit tells nothing while read only: the cursor moved, an undo or redo with none to make", () => {
    const { view, told } = pane(true);
    act(() => {
      key(view, "ArrowLeft");
      key(view, "ArrowDown");
      key(view, "End");
      key(view, "a", { ctrlKey: true });
      key(view, "c", { ctrlKey: true });
    });
    expect(told).toEqual([]);
    // Undo and redo, each with none left to make.
    act(() => root!.unmount());
    const fresh = document.createElement("div");
    document.body.append(fresh);
    root = createRoot(fresh);
    const said: string[] = [];
    act(() => root!.render(<TextPane text={TEXT} readOnly onEdit={() => undefined} onCursor={() => undefined} onDropped={() => said.push("dropped")} status="" width={400} onWidth={() => undefined} onClose={() => undefined} />));
    const v = EditorView.findFromDOM(fresh.querySelector<HTMLElement>(".cm-editor")!)!;
    act(() => {
      key(v, "z", { ctrlKey: true });
      key(v, "y", { ctrlKey: true });
      input("historyUndo")(v);
      input("historyRedo")(v);
    });
    expect(said).toEqual([]);
  });

  it("the probe of a key's command changes nothing: the pane, its history and its selection stay as they were", () => {
    const { view } = pane(true);
    const state = view.state;
    act(() => {
      for (const [, way, edits] of WAYS) if (edits) way(view);
    });
    expect(view.state.doc).toBe(state.doc);
    expect(undoDepth(view.state)).toBe(undoDepth(state));
    expect(redoDepth(view.state)).toBe(redoDepth(state));
    expect(view.state.selection.eq(state.selection)).toBe(true);
  });
});
