// One compile and one check per text, shared by every pane, and nothing kept of a text not checked.
//
// Guards:
// - a result is kept under everything that was read to make it (the text, the layout, the
//   compiler's version): one answered from what is kept is byte for byte the one compiled now;
// - a text is lowered once and checked once however many panes, saves and deploys ask;
// - a text the write-back check refuses can't be kept or deployed: before its verdict is had,
//   after, and when asked while the check is still running;
// - a verdict answers for the text it was worked out on and no other: one that lands late, for an
//   older text, opens nothing for a newer one;
// - only a canvas that is read, and held to the code the server runs, is drawn from a text's
//   steps before its verdict: one that can be edited waits for it, and gets nothing of a text
//   refused;
// - a text nested near the bound and past it is answered the same by the steps, the check and the
//   two in one pass, on the wasm build the worker runs, and none of them traps.
//
// Why: the editor draws a deployed version's canvas from its text's steps before the check has
// ended (the check is most of a compile's time, compiler.ts), and keeps results to share them. A
// key that left an input out would show one text's canvas for another; a save or a deploy that
// didn't wait would send a text the compiler refuses; a canvas edited before its verdict would be
// written back as another text than the one typed.
//
// If it fails: a stale canvas is shown for a text or a layout, a refused text is saved or
// proposed from the editor, or a person edits steps the compiler does not stand behind.

import { readFileSync } from "node:fs";
import { isVerdict, printed } from "./printed";
import { join } from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import { Evaluator, check_text, compile_checked, compile_steps, compile_text, compiler_version, initSync, kept_layout_from, make_room } from "../wasm/holon_wasm.js";
import type { WorkerAsk, WorkerSaid } from "./compileWorker";
import * as here from "./compiler";
import type { CompileInput, Compiled, CompiledOk } from "./compiler";
import type { FlowDocument } from "./server";
import { buildSample, samples } from "./samples";
import { knownNames, rememberName } from "./docUnits";
import { writtenState } from "./holonText";

const WASM = readFileSync(join(process.cwd(), "wasm", "holon_wasm_bg.wasm"));
initSync({ module: WASM });

// Every sample compiled a few times over (chess alone is seconds).
const LONG = 30_000;

/** A text that lowers to steps and that the write-back check refuses (holon-author's on_par.rs
 *  `OWED`, "an action awaiting its own flow's action"). */
const REFUSED = 'import { action, flow } from "holon"\nimport { go } from "flow:me"\n\nflow("me")\n\nexport const go = action(async (input) => {\n  const r = await go(input)\n  return r\n})\n';

/** `doc` with its first node moved: a canvas drawn by hand. */
function moved(doc: FlowDocument): FlowDocument {
  const nodes = (doc.nodes as { position: { x: number; y: number } }[]).map((n, i) => (i === 0 ? { ...n, position: { x: n.position.x + 40, y: n.position.y + 8 } } : n));
  return { ...doc, nodes };
}

describe("a result kept is the result compiled now", () => {
  afterEach(() => here.forgetCompiled());

  // A test a sample: each compiles its text a few times over (chess alone is seconds).
  it.each(samples().map((s) => [s.name, s] as const))(
    "%s, with no layout and with one: kept, asked again, and compiled afresh are the same bytes",
    (_name, s) => {
      const fresh = JSON.stringify(compile_steps(here.inputOf(s.text, null)));
      const first = here.requestCompiled(s.text, null, { flow: s.name }).value!;
      expect(JSON.stringify(first)).toBe(fresh);
      // Asked again: the one kept, not another compile.
      expect(here.requestCompiled(s.text, null, { flow: s.name }).value).toBe(first);
      // The steps shown before the check are the steps of a compile held to it.
      expect(fresh).toBe(JSON.stringify(compile_text(s.text, null)));
      // With a layout: another result, its own bytes.
      const c = first as CompiledOk;
      const { layout } = kept_layout_from(moved(c.doc), c.unit!, c.doc) as { layout: unknown };
      expect(layout).not.toBeNull();
      const drawn = here.requestCompiled(s.text, layout, { flow: s.name }).value!;
      expect(drawn).not.toBe(first);
      expect(JSON.stringify(drawn)).toBe(JSON.stringify(compile_steps(here.inputOf(s.text, layout))));
      expect(JSON.stringify(drawn)).not.toBe(fresh);
      // Asked for checked with nothing had (one pass over the text): the same bytes again, and
      // then the one kept for who asks for its steps.
      here.forgetCompiled();
      const checked = here.requestChecked(s.text, null, { flow: s.name }).value!;
      expect(JSON.stringify(checked)).toBe(fresh);
      expect(here.requestCompiled(s.text, null, { flow: s.name }).value).toBe(checked);
      expect(here.verdictNow(s.text)).toEqual({ ok: true });
    },
    LONG,
  );

  // Guards: room made for a large text's compile changes nothing of what the compile says.
  // If it fails: the worker, which makes room first, answers differently from the page.
  it("room made before a compile changes nothing of what it says, and room that can't be had is refused", () => {
    const s = samples()[0];
    const before = JSON.stringify(compile_checked(here.inputOf(s.text, null)));
    expect(make_room(64 * 1048576)).toBe(true);
    expect(JSON.stringify(compile_checked(here.inputOf(s.text, null)))).toBe(before);
    expect(make_room(0xffff0000)).toBe(false);
    expect(JSON.stringify(compile_steps(here.inputOf(s.text, null)))).toBe(before);
  });

  it("a text nested near the bound and past it: the steps, the check and the one pass answer the same, and none traps", () => {
    // `f` can't fail (`x ?? 0`): with `x + 1`, which can since stage 3 step 6, each call is a step
    // on the route's chain, and the printer works through a hundred of them for seconds before it
    // refuses a text this deep. How deep a text nests is what this holds.
    const nested = (n: number) => `import { flow, route } from "holon"\n\nflow("deep", { deployment: { port: 8999 } })\n\nfunction f(x) {\n  return x ?? 0\n}\n\nroute.post("/", (req) => {\n  const a = req.json.a\n  return ${"f(".repeat(n)}a${")".repeat(n)}\n})\n`;
    // The compiler's bound is 128 levels (holon-author's nesting.rs).
    for (const n of [8, 112, 120, 128, 129, 512]) {
      const text = nested(n);
      const steps = compile_steps(here.inputOf(text, null)) as Compiled;
      const verdict = check_text({ text, version: compiler_version() }) as here.Verdict;
      const whole = compile_checked(here.inputOf(text, null)) as Compiled;
      expect(JSON.stringify(whole), String(n)).toBe(JSON.stringify(verdict.ok ? steps : verdict));
      expect(JSON.stringify(whole), String(n)).toBe(JSON.stringify(compile_text(text, null)));
      if (!steps.ok) expect(JSON.stringify(steps), String(n)).toBe(JSON.stringify(verdict));
    }
    expect((compile_steps(here.inputOf(nested(8), null)) as Compiled).ok).toBe(true);
    const past = compile_steps(here.inputOf(nested(512), null)) as Compiled;
    expect(!past.ok && past.error).toMatch(/levels deep/);
    // The bridge still answers after: nothing fell.
    expect((compile_steps(here.inputOf(samples()[0].text, null)) as Compiled).ok).toBe(true);
  });

  it("a result is kept under every field a compile reads: change any one, and it is another key", () => {
    // Every field of the input, each with another value: a field added to CompileInput and not
    // listed here doesn't type-check.
    const base = { text: "a", layout: { unit: "u", at: { h: [[1, 2]] } }, version: "1" } satisfies Record<keyof CompileInput, unknown>;
    const other = { text: "b", layout: { unit: "u", at: { h: [[1, 3]] } }, version: "2" } satisfies Record<keyof CompileInput, unknown>;
    for (const field of Object.keys(base) as (keyof CompileInput)[]) {
      expect(here.keyOf("compile", { ...base, [field]: other[field] }), field).not.toBe(here.keyOf("compile", base));
    }
    // Written the same however its fields were put in; a layout absent is one key with null.
    expect(here.keyOf("compile", { version: "1", layout: { at: { h: [[1, 2]] }, unit: "u" }, text: "a" })).toBe(here.keyOf("compile", base));
    expect(here.keyOf("compile", here.inputOf("a", undefined))).toBe(here.keyOf("compile", here.inputOf("a", null)));
    // The check reads no layout: its key is the text and the version.
    expect(here.keyOf("check", { text: "a", version: "1" })).not.toBe(here.keyOf("check", { text: "a", version: "2" }));
    expect(here.keyOf("check", { text: "a", version: "1" })).not.toBe(here.keyOf("compile", { text: "a", layout: null, version: "1" }));
  });

  it("the compiler reads the input and nothing else: a field it doesn't know, one missing, or another compiler's is refused", () => {
    const input = here.inputOf(samples()[0].text, null);
    expect(input.version).toBe(compiler_version());
    expect((compile_steps(input) as Compiled).ok).toBe(true);
    expect(() => compile_steps({ ...input, extra: 1 })).toThrow(/extra/);
    expect(() => compile_steps({ text: input.text, layout: null })).toThrow(/version/);
    expect(() => compile_steps({ ...input, version: "other" })).toThrow(/compiler other/);
    expect(() => check_text({ text: input.text, version: input.version, layout: null })).toThrow(/layout/);
  });

  it("two compiles of one flow are kept, not a third", () => {
    const [a, b, c] = ["1", "2", "3"].map((n) => samples()[0].text.replace(/$/, `\n// ${n}\n`));
    const first = here.requestCompiled(a, null, { flow: "f" }).value;
    here.requestCompiled(b, null, { flow: "f" });
    expect(here.requestCompiled(a, null, { flow: "f" }).value).toBe(first);
    here.requestCompiled(c, null, { flow: "f" });
    // `b` was used longest ago: it went, and is compiled again when asked.
    expect(here.compiledNow(a)).toBe(first);
    const again = here.requestCompiled(b, null, { flow: "f" }).value;
    expect(JSON.stringify(again)).toBe(JSON.stringify(compile_steps(here.inputOf(b, null))));
  });
});

// ── with a worker ───────────────────────────────────────────────────────────────────────────
// The page's side as it runs in a browser: asks go to a worker and are answered later. The worker
// here answers when the test says, with the bridge's own answers, so a test stands between a
// text's steps and its verdict.
type Sent = { id: number; ask: WorkerAsk };
class FakeWorker {
  static all: FakeWorker[] = [];
  static asked: WorkerAsk[] = [];
  onmessage: ((e: { data: WorkerSaid }) => void) | null = null;
  onerror: ((e: unknown) => void) | null = null;
  /** The compiler build the workers started now run (wasmBuild.ts). */
  static build = "one";
  waiting: Sent[] = [];
  ended = false;
  constructor() {
    FakeWorker.all.push(this);
  }
  postMessage(m: Sent) {
    FakeWorker.asked.push(m.ask);
    this.waiting.push(m);
  }
  terminate() {
    this.ended = true;
    this.waiting = [];
  }
  /** Answer what waits, as compileWorker.ts does. */
  answer() {
    const m = this.waiting.shift();
    if (!m) return false;
    try {
      this.onmessage?.({ data: { id: m.id, ok: true, value: answerOf(m.ask), ms: 1, build: FakeWorker.build } });
    } catch (e) {
      this.onmessage?.({ data: { id: m.id, ok: false, error: e instanceof Error ? e.message : String(e), ms: 1, build: FakeWorker.build, verdict: isVerdict(e) } });
    }
    return true;
  }
}
function answerOf(ask: WorkerAsk): unknown {
  if (ask.op === "compile") return compile_steps(ask.input);
  if (ask.op === "check") return check_text(ask.input);
  if (ask.op === "whole") return compile_checked(ask.input);
  if (ask.op === "keep") {
    const c = compile_steps(ask.input) as Compiled;
    if (!c.ok) throw new Error(c.error);
    return kept_layout_from(JSON.parse(ask.canvas), c.unit!, c.doc);
  }
  if (ask.op === "print") {
    const ev = new Evaluator();
    try {
      return ask.lines ? printed(ev, ask.name, JSON.parse(ask.doc), ask.names, ask.bindings, true) : printed(ev, ask.name, JSON.parse(ask.doc), ask.names, ask.bindings, false);
    } finally {
      ev.free();
    }
  }
  // What a graph declares: its answer is not read here, only when it comes.
  if (ask.op === "facts") return {};
  throw new Error(`not answered here: ${ask.op}`);
}

const tick = () => new Promise((r) => setTimeout(r, 5));
/** The worker answers the next thing waiting of `op`; false when nothing of it waits. */
async function answer(op: WorkerAsk["op"]): Promise<boolean> {
  await tick();
  const w = FakeWorker.all.find((x) => !x.ended && x.waiting[0]?.ask.op === op);
  if (!w) return false;
  w.answer();
  await tick();
  return true;
}
const count = (op: WorkerAsk["op"]) => FakeWorker.asked.filter((a) => a.op === op).length;
const settled = async (p: Promise<unknown>) => Promise.race([p.then(() => "kept" as const, () => "refused" as const), tick().then(() => "waiting" as const)]);

async function withWorker() {
  FakeWorker.all = [];
  FakeWorker.asked = [];
  FakeWorker.build = "one";
  vi.resetModules();
  vi.stubGlobal("Worker", FakeWorker);
  // The modules are loaded anew, the bridge with them.
  (await import("../wasm/holon_wasm.js")).initSync({ module: WASM });
  const compiler = await import("./compiler");
  const { flowToKeepLater, keptDocumentLater, takenDocument } = await import("./keptFlow");
  expect(compiler.BACKGROUND).toBe(true);
  return { compiler, flowToKeepLater, keptDocumentLater, takenDocument };
}
/** `text`'s steps, straight from the bridge. */
const stepsOf = (text: string) => compile_steps(here.inputOf(text, null)) as CompiledOk;

describe("with a worker: steps at once, one check per text, and nothing kept before it", () => {
  afterEach(() => vi.unstubAllGlobals());

  it("a text's steps are answered before its check, which then runs though nobody asked for it", async () => {
    const { compiler } = await withWorker();
    const text = samples()[0].text;
    const h = compiler.requestCompiled(text, null, { flow: "f" });
    expect(await answer("compile")).toBe(true);
    expect(((await h.promise) as Compiled).ok).toBe(true);
    // Not checked yet: the steps alone are no answer to what must be checked.
    expect(compiler.verdictNow(text)).toBeUndefined();
    expect(compiler.checkedNow(text)).toBeUndefined();
    expect(await answer("check")).toBe(true);
    expect(compiler.verdictNow(text)).toEqual({ ok: true });
    expect(compiler.checkedNow(text)).toBe(await h.promise);
  });

  it("one compile and one check of a text, however many panes, saves and deploys ask", async () => {
    const { compiler, flowToKeepLater } = await withWorker();
    const text = samples()[0].text;
    const asks = [compiler.requestCompiled(text, null), compiler.requestChecked(text), compiler.requestCompiled(text), compiler.requestChecked(text, null)];
    expect(await answer("compile")).toBe(true);
    const c = (await asks[0].promise) as CompiledOk;
    const saving = flowToKeepLater(moved(c.doc), text, c.unit, { flow: "f" });
    const verdicts = [compiler.requestVerdict(text), compiler.requestVerdict(text)];
    expect(await answer("check")).toBe(true);
    expect(await answer("keep")).toBe(true);
    expect((await saving).layout).not.toBeNull();
    for (const a of asks) expect(((await a.promise) as Compiled).ok).toBe(true);
    for (const v of verdicts) expect(await v.promise).toEqual({ ok: true });
    // Asked again once had: from what is kept.
    expect(compiler.requestChecked(text).value).toBe(c);
    const again = flowToKeepLater(c.doc, text, c.unit);
    expect(await answer("keep")).toBe(true);
    expect((await again).layout).toBeNull();
    expect([count("compile"), count("check")]).toEqual([1, 1]);
  });

  it("a text the check refuses can't be kept or deployed: asked while it is checked, after, or before it was ever compiled", async () => {
    const { compiler, flowToKeepLater } = await withWorker();
    const h = compiler.requestCompiled(REFUSED, null, { flow: "f" });
    expect(await answer("compile")).toBe(true);
    const c = (await h.promise) as CompiledOk;
    // Its steps are shown: the canvas has them, and its unit.
    expect(c.ok && c.unit !== null).toBe(true);
    const said = (check_text({ text: REFUSED, version: compiler_version() }) as { error: string }).error;

    // Deploy or save clicked while the check runs: it waits, and nothing is read off the canvas.
    const during = flowToKeepLater(c.doc, REFUSED, c.unit, { flow: "f" });
    expect(await settled(during)).toBe("waiting");
    expect(count("keep")).toBe(0);
    expect(await answer("check")).toBe(true);
    await expect(during).rejects.toThrow(said);

    // After the verdict: refused at once, from what is kept.
    await expect(flowToKeepLater(c.doc, REFUSED, c.unit)).rejects.toThrow(said);
    // What shows mistakes says the text failed, as a compile held to the check does.
    expect(compiler.checkedNow(REFUSED)).toEqual(compile_text(REFUSED, null));
    expect(await compiler.requestChecked(REFUSED).promise).toEqual(compile_text(REFUSED, null));
    expect([count("compile"), count("check"), count("keep")]).toEqual([1, 1, 0]);

    // Before anything was compiled (a canvas printed and kept straight away): checked first.
    compiler.forgetCompiled();
    const before = flowToKeepLater(c.doc, REFUSED, c.unit);
    expect(await settled(before)).toBe("waiting");
    expect(await answer("check")).toBe(true);
    await expect(before).rejects.toThrow(said);
    expect(count("keep")).toBe(0);
  });

  it("asked for checked with nothing had: one pass over the text gives its steps and its verdict, each kept as if asked alone", async () => {
    const { compiler } = await withWorker();
    const text = samples()[0].text;
    const h = compiler.requestChecked(text, null, { flow: "f" });
    // Who asks for its steps meanwhile waits on the same pass.
    const beside = compiler.requestCompiled(text, null, { flow: "f" });
    expect(compiler.compiledNow(text)).toBeUndefined();
    expect(await answer("whole")).toBe(true);
    const c = await h.promise;
    expect(JSON.stringify(c)).toBe(JSON.stringify(stepsOf(text)));
    expect(await beside.promise).toBe(c);
    expect(compiler.compiledNow(text)).toBe(c);
    expect(compiler.verdictNow(text)).toEqual({ ok: true });
    expect(compiler.requestChecked(text).value).toBe(c);
    expect(await answer("check")).toBe(false);
    expect([count("whole"), count("compile"), count("check")]).toEqual([1, 0, 0]);

    // A text refused: what the check says, and no steps kept of it.
    const bad = compiler.requestChecked(REFUSED, null, { flow: "g" });
    expect(await answer("whole")).toBe(true);
    expect(await bad.promise).toEqual(compile_text(REFUSED, null));
    expect(compiler.compiledNow(REFUSED)).toBeUndefined();
    expect(compiler.verdictNow(REFUSED)).toEqual(compile_text(REFUSED, null));
  });

  it("a verdict answers for its own text: one landing late, for an older text, lets nothing of a newer one be kept", async () => {
    const { compiler, flowToKeepLater } = await withWorker();
    const older = samples()[0].text;
    const c = stepsOf(REFUSED);
    // The older text's check is running when the newer text is to be kept.
    const first = compiler.requestVerdict(older, { flow: "f" });
    const saving = flowToKeepLater(c.doc, REFUSED, c.unit, { flow: "f" });
    expect(await answer("check")).toBe(true);
    expect(await first.promise).toEqual({ ok: true });
    // The older text is taken; the newer one is still not checked, and nothing was read of it.
    expect(compiler.verdictNow(older)).toEqual({ ok: true });
    expect(compiler.verdictNow(REFUSED)).toBeUndefined();
    expect(await settled(saving)).toBe("waiting");
    expect(count("keep")).toBe(0);
    expect(await answer("check")).toBe(true);
    await expect(saving).rejects.toThrow((check_text({ text: REFUSED, version: compiler_version() }) as { error: string }).error);
    expect(count("keep")).toBe(0);
    // Nor does it answer for the same text under another compiler.
    expect(compiler.keyOf("check", { text: older, version: "another" })).not.toBe(compiler.keyOf("check", { text: older, version: compiler_version() }));
  });

  it("a canvas is drawn from steps alone only where it is read and held to the server's code; one to edit waits for the verdict", async () => {
    const { compiler, keptDocumentLater, takenDocument } = await withWorker();
    const text = samples()[0].text;
    const unit = stepsOf(text).unit!;
    // Read only, held to the unit that runs: drawn when its steps are lowered.
    const view = keptDocumentLater(text, null, unit, { flow: "f" }, "steps");
    expect(await answer("compile")).toBe(true);
    const shown = await view;
    expect(compiler.verdictNow(text)).toBeUndefined();
    // To be edited: the same canvas, once its text is taken.
    const edit = keptDocumentLater(text, null, unit, { flow: "f" });
    const passing = takenDocument(shown);
    expect(await settled(edit)).toBe("waiting");
    expect(await settled(passing)).toBe("waiting");
    expect(await answer("check")).toBe(true);
    expect(await edit).toBe(shown);
    expect(await passing).toBe(shown);

    // Held to no unit, steps alone are not asked for: it is checked whatever was asked.
    const other = `${text}\n// other\n`;
    const loose = keptDocumentLater(other, null, null, { flow: "f" }, "steps");
    expect(await answer("whole")).toBe(true);
    await loose;
    expect(compiler.verdictNow(other)).toEqual({ ok: true });

    // A text refused: its steps can be read where they are held to what runs; nothing to edit.
    const bad = stepsOf(REFUSED);
    const read = keptDocumentLater(REFUSED, null, bad.unit, { flow: "g" }, "steps");
    expect(await answer("compile")).toBe(true);
    const doc = await read;
    const toEdit = keptDocumentLater(REFUSED, null, bad.unit, { flow: "g" });
    toEdit.catch(() => undefined);
    const pass = takenDocument(doc);
    expect(await answer("check")).toBe(true);
    await expect(toEdit).rejects.toThrow((check_text({ text: REFUSED, version: compiler_version() }) as { error: string }).error);
    expect(await pass).toBeNull();
  });

  // Guards: what is kept is one compiler build's; an answer from another build empties it.
  // If it fails: after a rebuild or a server upgrade under an open page, steps and verdicts of the
  // compiler before are shown, saved and deployed as the new one's.
  it("kept results are one build's: an answer from another build, and nothing the one before said is answered from", async () => {
    const { compiler } = await withWorker();
    const [first, second] = [samples()[0].text, samples()[1].text];
    compiler.requestChecked(first, null, { flow: "f" });
    expect(await answer("whole")).toBe(true);
    expect(compiler.compiledNow(first)).toBeDefined();
    expect(compiler.verdictNow(first)).toEqual({ ok: true });
    // The same build goes on answering: what is kept stays.
    compiler.requestChecked(second, null, { flow: "g" });
    expect(await answer("whole")).toBe(true);
    expect(compiler.compiledNow(first)).toBeDefined();
    // The worker started again runs another wasm, under the same version.
    FakeWorker.build = "two";
    const other = `${second}\n// other\n`;
    compiler.requestChecked(other, null, { flow: "g" });
    expect(await answer("whole")).toBe(true);
    expect(compiler.compiledNow(first)).toBeUndefined();
    expect(compiler.verdictNow(first)).toBeUndefined();
    expect(compiler.compiledNow(second)).toBeUndefined();
    // What that build said is kept, and the first text is asked of it anew.
    expect(compiler.verdictNow(other)).toEqual({ ok: true });
    const before = count("whole");
    const again = compiler.requestChecked(first, null, { flow: "f" });
    expect(again.done).toBe(false);
    expect(await answer("whole")).toBe(true);
    expect(count("whole")).toBe(before + 1);
    expect(JSON.stringify(await again.promise)).toBe(JSON.stringify(stepsOf(first)));
  });

  // Guards: two wasm files that differ are named differently, and one file always the same.
  it("a build is named by its bytes: one byte changed is another build", async () => {
    const { buildOf } = await import("./wasmBuild");
    const a = new Uint8Array(WASM);
    const b = a.slice();
    b[b.length >> 1] ^= 1;
    expect(buildOf(a)).toBe(buildOf(new Uint8Array(WASM)));
    expect(buildOf(b)).not.toBe(buildOf(a));
    expect(buildOf(a.slice(0, a.length - 1))).not.toBe(buildOf(a));
  });

  // Guards: a text being typed is drawn from its steps before its check has ended.
  // If it fails: the marks and Problems, which ask first, start one pass for steps and check, and
  // the canvas waits for the whole of it with nothing new to show.
  it("a text's mistakes asked for apart: its steps are had before, and without, its check", async () => {
    const { compiler } = await withWorker();
    const text = samples()[0].text;
    const marks = compiler.requestChecked(text, undefined, { flow: "f", apart: true });
    const drawn = compiler.requestCompiled(text, undefined, { flow: "f" });
    expect(count("whole")).toBe(0);
    expect(await answer("compile")).toBe(true);
    expect(JSON.stringify(await drawn.promise)).toBe(JSON.stringify(stepsOf(text)));
    expect(compiler.verdictNow(text)).toBeUndefined();
    expect(await settled(marks.promise)).toBe("waiting");
    expect(await answer("check")).toBe(true);
    expect(await settled(marks.promise)).toBe("kept");
    expect(count("compile")).toBe(1);
    expect(count("check")).toBe(1);
  });

  it("a text typed over is not checked for nobody; the newest is", async () => {
    const { compiler } = await withWorker();
    const [a, b, c] = ["1", "2", "3"].map((n) => `${samples()[0].text}\n// ${n}\n`);
    for (const text of [a, b, c]) {
      const h = compiler.requestCompiled(text, null, { flow: "f" });
      // A compile goes before a check that waits or runs.
      expect(await answer("compile")).toBe(true);
      await h.promise;
    }
    // Two compiles of the flow are kept: the first text's check was let go with its compile.
    expect(compiler.compiledNow(a)).toBeUndefined();
    while (await answer("check"));
    expect(compiler.verdictNow(a)).toBeUndefined();
    expect(compiler.verdictNow(b)).toEqual({ ok: true });
    expect(compiler.verdictNow(c)).toEqual({ ok: true });
  });
});

// ── a graph written as code ─────────────────────────────────────────────────────────────────
// Guards:
// - a graph state is written as code once, whoever asks and however many (the code pane, the
//   Inspector's line, the statements view, a save, a deploy; holonText.ts's printLater and
//   printLinesLater): one request reaches the worker, its answer or the compiler's refusal is
//   kept for who asks next, and a node moved is the same state;
// - a state nobody waits on any more is let go (its worker ended), and only then: one asker
//   leaving does not end what another waits on;
// - the graph's facts (what replay and deploy read) are answered before a writing that has not
//   started, and a writing that runs is never put back.
//
// Why: seen on a 2,000-node flow, 2026-12-07 (the page's own record, `holon:work`): one change
// of the graph was written three times over two minutes, each refused alike, and the facts
// waited 87 seconds behind them, so replay and deploy stood on the old graph meanwhile.
//
// If it fails: a large graph is written more than once per change, or its facts wait behind a
// writing again.
describe("with a worker: a graph is written as code once per state, and its facts go first", { timeout: LONG }, () => {
  afterEach(() => vi.unstubAllGlobals());

  const HELLO = samples().find((s) => s.name === "hello-api")!;
  type Doc = { nodes: { id: string; data: { name: string; params: { kind: string; name: string; value?: string }[] }; position: { x: number; y: number } }[]; edges: unknown[]; server?: unknown };
  async function writers() {
    const { compiler } = await withWorker();
    const { printLater, printLinesLater } = await import("./holonText");
    const ev = new Evaluator();
    const doc = buildSample(HELLO, ev) as unknown as Doc;
    /** Another graph state: a value of one node changed. */
    const changed = (d: Doc, to: string): Doc => {
      let done = false;
      const nodes = d.nodes.map((n) => {
        const at = done ? -1 : n.data.params.findIndex((p) => p.kind === "Frozen" && typeof p.value === "string" && p.value.includes("Hello"));
        if (at < 0) return n;
        done = true;
        return { ...n, data: { ...n.data, params: n.data.params.map((p, i) => (i === at ? { ...p, value: p.value!.replace("Hello", to) } : p)) } };
      });
      expect(done).toBe(true);
      return { ...d, nodes };
    };
    /** The same state, drawn elsewhere. */
    const movedTo = (d: Doc): Doc => ({ ...d, nodes: d.nodes.map((n) => ({ ...n, position: { x: n.position.x + 300, y: n.position.y + 90 } })) });
    const BY = ["code pane", "statements view", "save", "deploy", "code pane: what the graph stood for"];
    /** The i-th asker: every third wants the lines too (the Inspector), the others the text. */
    const ask = (d: Doc, i: number) => (i % 3 === 2 ? printLinesLater("hello-api", d as never, ev, { by: "inspector: the node's line" }) : printLater("hello-api", d as never, ev, { by: BY[i % BY.length] }));
    const textOf = (v: unknown) => (typeof v === "string" ? v : (v as { text: string }).text);
    const facts = () => compiler.requestFacts(() => ({}), "8101", [[], [], [], undefined], () => ({}), { by: "graph facts" });
    return { compiler, ev, doc, changed, movedTo, ask, textOf, facts };
  }
  const posted = () => FakeWorker.asked.map((a) => a.op);
  /** The worker that was handed a request of `op`, once it was (a writing starts two tasks
   *  after it is asked; however long the machine takes to get there). */
  const started = async (op: WorkerAsk["op"]) => {
    for (let i = 0; i < 2000; i++) {
      const w = FakeWorker.all.find((x) => !x.ended && x.waiting[0]?.ask.op === op);
      if (w) return w;
      await tick();
    }
    throw new Error(`no ${op} reached the worker`);
  };
  const answered = async (op: WorkerAsk["op"]) => {
    (await started(op)).answer();
    await tick();
  };

  it.each([1, 2, 7])("%i askers of one graph state: one request, one answer for all, kept for who asks next, and for the graph moved", async (n) => {
    const { compiler, doc, movedTo, ask, textOf } = await writers();
    performance.clearMeasures(compiler.WORK);
    // Some ask before it starts, the rest while it runs.
    const early = Array.from({ length: Math.ceil(n / 2) }, (_, i) => ask(doc, i));
    await started("print");
    const late = Array.from({ length: n - early.length }, (_, i) => ask(doc, early.length + i));
    expect(count("print")).toBe(1);
    await answered("print");
    const said = await Promise.all([...early, ...late].map((h) => h.promise));
    const text = textOf(said[0]);
    expect(text).toContain('flow("hello-api"');
    for (const s of said) expect(textOf(s)).toBe(text);
    // The page's own record of it: one request, every asker named.
    const noted = performance.getEntriesByName(compiler.WORK).map((e) => (e as PerformanceMeasure).detail as { op: string; by: string[]; ended: string });
    expect(noted.filter((d) => d.op === "print")).toHaveLength(1);
    expect(noted.find((d) => d.op === "print")!.by).toHaveLength(n);
    expect(noted.find((d) => d.op === "print")!.ended).toBe("answered");
    // Asked again, by either kind of asker, and for the same graph drawn elsewhere: had at once.
    for (const d of [doc, movedTo(doc)])
      for (const i of [0, 2]) {
        const again = ask(d, i);
        expect(again.done).toBe(true);
        expect(textOf(again.value)).toBe(text);
      }
    await tick();
    expect(count("print")).toBe(1);
  });

  it("a graph the compiler refuses to write is refused once: who asks next is told the same at once", async () => {
    const { compiler, ev, doc, ask } = await writers();
    // A graph the compiler refuses to write: the sample with one node taken out, the first such
    // that the printer itself refuses.
    const none = doc.nodes
      .map((gone) => ({ ...doc, nodes: doc.nodes.filter((n) => n !== gone), edges: (doc.edges as { source: string; target: string }[]).filter((e) => e.source !== gone.id && e.target !== gone.id) }))
      .find((d) => {
        try {
          printed(ev, "hello-api", d, {}, undefined, false);
          return false;
        } catch {
          return true;
        }
      })!;
    expect(none).toBeDefined();
    const asks = [ask(none, 0), ask(none, 2), ask(none, 1)];
    const ends = asks.map((h) => h.promise.then(() => null, (e: unknown) => e));
    await answered("print");
    const why = await Promise.all(ends);
    for (const e of why) expect(e).toBeInstanceOf(compiler.Refused);
    for (const i of [0, 2]) {
      const again = ask(none, i);
      expect(again.done).toBe(true);
      expect(again.failed).toBe(true);
      expect(again.error).toBe(why[0]);
    }
    await tick();
    expect(count("print")).toBe(1);
  });

  it("the compiler failing on a writing says nothing of the graph: it is not kept, and asked again is written", async () => {
    const { compiler, doc, ask, textOf } = await writers();
    const first = ask(doc, 0);
    const end = first.promise.then(() => null, (e: unknown) => e);
    const w = await started("print");
    const m = w.waiting.shift()!;
    w.onmessage?.({ data: { id: m.id, ok: false, error: "unreachable", ms: 1, fatal: true } });
    expect(await end).toBeInstanceOf(compiler.CompilerFailed);
    const again = ask(doc, 0);
    expect(again.done).toBe(false);
    await answered("print");
    expect(textOf(await again.promise)).toContain('flow("hello-api"');
    expect(count("print")).toBe(2);
  });

  it("a new graph state lets the old one go once nobody waits on it, not before", async () => {
    const { compiler, doc, changed, ask, textOf } = await writers();
    const [a, b] = [ask(doc, 0), ask(doc, 2)];
    const gone = a.promise.then(() => "answered", (e: unknown) => e);
    const w = await started("print");
    expect(w.waiting[0].ask.op).toBe("print");
    // One asker leaves (the Inspector's node is no longer selected): the other still waits.
    b.release();
    await tick();
    expect(w.ended).toBe(false);
    // The graph changes: the pane lets the old state go and asks for the new one.
    a.release();
    const next = ask(changed(doc, "Hi"), 0);
    expect(w.ended).toBe(true);
    expect(await gone).toBeInstanceOf(compiler.Superseded);
    await answered("print");
    expect(textOf(await next.promise)).toContain("Hi, ");
    expect(count("print")).toBe(2);
    // The old state was never answered: asked again, it is written.
    const again = ask(doc, 0);
    expect(again.done).toBe(false);
    again.release();
  });

  it("a state let go before its writing started never reaches the worker", async () => {
    const { doc, changed, ask, textOf } = await writers();
    const states = ["Hi", "Hey", "Yo"].map((to) => changed(doc, to));
    // Three changes of the graph in a row, as fast as they are made.
    let h = ask(doc, 0);
    for (const s of states) {
      h.release();
      h = ask(s, 0);
    }
    await answered("print");
    expect(textOf(await h.promise)).toContain("Yo, ");
    expect(count("print")).toBe(1);
  });

  it("the graph's facts are asked a task after its writing, and answered first", async () => {
    const { compiler, doc, ask, facts } = await writers();
    // As a change of the graph does: the pane's effect asks for the code, and App.tsx asks for
    // the facts in a task of its own, after.
    const written = ask(doc, 0);
    let known: ReturnType<typeof facts> | null = null;
    compiler.nextTask(() => {
      known = facts();
    });
    await started("facts");
    expect(posted()).toEqual(["facts"]);
    await answered("facts");
    await known!.promise;
    expect(posted()).toEqual(["facts", "print"]);
    await answered("print");
    await written.promise;
  });

  it("a writing that runs is not put back for the facts; the facts go before a writing that waits", async () => {
    const { doc, changed, ask, facts } = await writers();
    const first = ask(doc, 0);
    const w = await started("print");
    expect(posted()).toEqual(["print"]);
    // While it runs: another state's writing is asked (another tab's), then the facts.
    const second = ask(changed(doc, "Hi"), 1);
    const known = facts();
    await tick();
    expect(w.ended).toBe(false);
    expect(posted()).toEqual(["print"]);
    await answered("print");
    await first.promise;
    expect(posted()).toEqual(["print", "facts"]);
    await answered("facts");
    await known.promise;
    await answered("print");
    await second.promise;
    expect(posted()).toEqual(["print", "facts", "print"]);
  });

  it("a refusal that is not the printer's verdict on the canvas is not kept: asked again, it is written", async () => {
    const { compiler, doc, ask, textOf } = await writers();
    const first = ask(doc, 0);
    const end = first.promise.then(() => null, (e: unknown) => e);
    const w = await started("print");
    const m = w.waiting.shift()!;
    // As compileWorker.ts says a RangeError (no verdict): not fatal, not the printer's.
    w.onmessage?.({ data: { id: m.id, ok: false, error: "Invalid string length", ms: 1 } });
    const why = await end;
    expect(why).toBeInstanceOf(compiler.Refused);
    expect((why as InstanceType<typeof compiler.Refused>).verdict).toBe(false);
    const again = ask(doc, 0);
    expect(again.done).toBe(false);
    await answered("print");
    expect(textOf(await again.promise)).toContain('flow("hello-api"');
  });

  it("another build answering forgets the kept writings", async () => {
    const { doc, ask, facts } = await writers();
    const h = ask(doc, 0);
    await answered("print");
    await h.promise;
    expect(ask(doc, 0).done).toBe(true);
    // The worker started again runs another wasm (a server upgraded under the open page).
    FakeWorker.build = "two";
    const known = facts();
    await answered("facts");
    await known.promise;
    const again = ask(doc, 0);
    expect(again.done).toBe(false);
    again.release();
  });

  it("the writing used last is kept longest: a state asked again outlives one asked since", async () => {
    const { doc, changed, ask } = await writers();
    const states = [doc, ...["Hi", "Hey", "Yo", "Ahoy"].map((to) => changed(doc, to))];
    for (const s of states.slice(0, 4)) {
      const h = ask(s, 0);
      await answered("print");
      await h.promise;
    }
    // The first asked again (a tab shown again), then a fifth state written.
    expect(ask(states[0], 0).done).toBe(true);
    const h = ask(states[4], 0);
    await answered("print");
    await h.promise;
    expect(ask(states[0], 0).done).toBe(true);
    const second = ask(states[1], 0);
    expect(second.done).toBe(false);
    second.release();
  });

  it("the last four states' answers are kept, not a fifth", async () => {
    const { doc, changed, ask } = await writers();
    const states = [doc, ...["Hi", "Hey", "Yo", "Ahoy"].map((to) => changed(doc, to))];
    for (const s of states) {
      const h = ask(s, 0);
      await answered("print");
      await h.promise;
    }
    for (const s of states.slice(1)) expect(ask(s, 0).done).toBe(true);
    const first = ask(states[0], 0);
    expect(first.done).toBe(false);
    first.release();
  });
});

// ── a writing's key ─────────────────────────────────────────────────────────────────────────
// Guards: two canvases with the same key are written as the same code (the safety direction of
// sharing one writing per key: a save or a deploy handed the kept code of a key gets this
// canvas's code). Over every sample, as built and changed in the ways a canvas changes without
// its code meaning another thing or with it: its node list or wire list in another order (a
// paste, an undo, a group, code moved in the pane), its nodes moved, the canvas's own fields on
// nodes and wires (selected, measured), another flow name, its names of holons, the names known
// on the page, and each part of the settings the printer reads (port, tags, taint, never_keep,
// browsers, limits, optional consents), each changed alone.
// Each canvas is written by the printer itself, here; every pair with one key must agree.
// If it fails: the key leaves out something the printer reads, and an asker can be handed the
// code of another canvas.
describe("a writing's key: the same key, the same code", () => {
  type Req = { limits?: Record<string, number>; optional?: string[] };
  type D = { nodes: { id: string; position: { x: number; y: number }; data: { body?: { hash?: string } }; [k: string]: unknown }[]; edges: Record<string, unknown>[]; server?: { port: string; requirements?: Req; tags?: string[]; taint?: string[]; never_keep?: string[]; browsers?: string }; names?: Record<string, string> };
  it("over every sample and the ways its canvas changes", { timeout: 4 * LONG }, async () => {
    const ev = new Evaluator();
    const wrong: string[] = [];
    let shared = 0;
    for (const s of samples()) {
      // The runner's own messages are answered between samples.
      await new Promise((r) => setImmediate(r));
      const doc = buildSample(s, ev) as unknown as D;
      const moved = (d: D): D => ({ ...d, nodes: d.nodes.map((n) => ({ ...n, position: { x: n.position.x + 300, y: n.position.y + 90 } })) });
      const server = doc.server ?? { port: "8080" };
      const req = server.requirements ?? {};
      const settings = (to: Partial<NonNullable<D["server"]>>): D => ({ ...doc, server: { ...server, ...to } });
      // A holon placed in it, by its hash: named otherwise on the page (the last variant: the
      // name stays remembered, and no later sample places the same holon).
      const placed = doc.nodes.map((n) => n.data.body?.hash).find((h): h is string => typeof h === "string");
      const variants: [string, string, D, (() => void)?][] = [
        ["as built", s.name, doc],
        ["nodes in the other order", s.name, { ...doc, nodes: [...doc.nodes].reverse() }],
        ["wires in the other order", s.name, { ...doc, edges: [...doc.edges].reverse() }],
        ["both lists in the other order", s.name, { ...doc, nodes: [...doc.nodes].reverse(), edges: [...doc.edges].reverse() }],
        ["moved", s.name, moved(doc)],
        ["moved, nodes in the other order", s.name, moved({ ...doc, nodes: [...doc.nodes].reverse() })],
        ["the canvas's own fields", s.name, { ...doc, nodes: doc.nodes.map((n) => ({ ...n, selected: true, dragging: false, measured: { width: 120, height: 40 } })), edges: doc.edges.map((e) => ({ ...e, selected: true, animated: false })) }],
        ["another port", s.name, { ...doc, server: { ...(doc.server ?? {}), port: doc.server?.port === "9999" ? "9998" : "9999" } }],
        ["another name", `${s.name}-2`, doc],
        ["its holons named otherwise", s.name, { ...doc, names: Object.fromEntries(Object.entries(doc.names ?? {}).map(([h, n]) => [h, `${n}_2`])) }],
        ["tagged", s.name, settings({ tags: [...(server.tags ?? []), "blue"] })],
        ["tainting", s.name, settings({ taint: [...(server.taint ?? []), "card"] })],
        ["never keeping", s.name, settings({ never_keep: [...(server.never_keep ?? []), "card"] })],
        ["for a browser", s.name, settings({ browsers: server.browsers === "chrome" ? "firefox" : "chrome" })],
        ["another limit", s.name, settings({ requirements: { ...req, limits: { ...(req.limits ?? {}), max_requests: (req.limits?.max_requests ?? 0) + 7 } } })],
        ["another optional consent", s.name, settings({ requirements: { ...req, optional: [...(req.optional ?? []), "secret:spare"] } })],
        ...(placed === undefined ? [] : [["its holon known by another name", s.name, doc, () => rememberName(placed, "renamed_on_the_page")] as [string, string, D, () => void]]),
      ];
      const by = new Map<string, { how: string; text: string }>();
      for (const [how, name, d, before] of variants) {
        before?.();
        const key = writtenState(name, d as never);
        let text: string;
        try {
          text = printed(ev, name, d, knownNames(), undefined, false);
        } catch (e) {
          text = `refused: ${(e as Error).message}`;
        }
        const had = by.get(key);
        if (had === undefined) by.set(key, { how, text });
        else {
          shared++;
          if (had.text !== text) wrong.push(`${s.name}: "${how}" has the key of "${had.how}" and is written otherwise`);
        }
      }
    }
    // The test is about something: some variants share a key (a move, the canvas's own fields).
    expect(shared).toBeGreaterThan(0);
    expect(wrong).toEqual([]);
  });
  it("a node's data changed in place is not seen: the editor never changes it so", () => {
    // What the key counts on (flowDoc.ts's dataDigest): a change makes a new data object. A
    // change made in place keeps the key and is written otherwise, so a kept writing would be
    // handed out for it. The review of a50af99c searched the editor for one and found none.
    const ev = new Evaluator();
    const s = samples().find((x) => x.name === "hello-api")!;
    const doc = buildSample(s, ev) as unknown as { nodes: { data: { params: { kind: string; value?: unknown }[] } }[] };
    const key = writtenState(s.name, doc as never);
    const text = printed(ev, s.name, doc, knownNames(), undefined, false);
    const p = doc.nodes.flatMap((n) => n.data.params).find((x) => x.kind === "Frozen" && typeof x.value === "string" && x.value.includes("Hello"))!;
    p.value = (p.value as string).replace("Hello", "Hi");
    expect(writtenState(s.name, doc as never)).toBe(key);
    expect(printed(ev, s.name, doc, knownNames(), undefined, false)).not.toBe(text);
  });
});
