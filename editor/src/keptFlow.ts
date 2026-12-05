// A flow as the server keeps it (docs/L4s/text-deploy-plan.md): its text, and where its canvas's
// nodes are when a person moved them (a layout). Every canvas the editor shows of a kept flow (a
// deployed version, a saved flow, a proposal, a run) is its text compiled here, through the same
// compiler the server and the command line compile it with (holon-author's `agent::canvas_of`,
// through the bridge), with its layout put back on it when it was drawn for that code. What is
// sent to be kept is the text (as typed, or the canvas printed) and the layout of the canvas.

import { kept_canvas, kept_layout_from, kept_layout_of } from "../wasm/holon_wasm.js";
import { compiled, CompilerFailed, requestCompiled, requestKept, requestVerdict, type Asked, type Held } from "./compiler";
import type { FlowDocument } from "./server";

/** Where a hand-drawn canvas's nodes are, handler by handler in its trace's order, and the code
 *  (unit, hex) it was drawn for (holon-author's `kept_layout::Layout`). */
export type Layout = { unit: string; at: Record<string, [number, number][]> };

/** What is sent to be kept: the text, and the layout when the canvas was moved by hand. */
export type KeptFlow = { text: string; layout: Layout | null };

/** A kept text's canvas, compiled here, with `layout` on it. Held to `unit` (the code it runs, when
 *  the server says): a text that compiles here to other code (another release's compiler) throws,
 *  since what is shown, and a run's steps laid on it, would be other code than runs. Throws the
 *  text's mistakes. */
export function keptDocument(text: string, layout?: Layout | null, unit?: string | null): FlowDocument {
  const kept = kept_canvas(text, layout ?? null) as { doc: FlowDocument; unit: string; placed: string | null };
  if (unit && kept.unit !== unit) {
    throw new Error(
      `its text compiles here to other code (${kept.unit.slice(0, 12)}) than it runs (${unit.slice(0, 12)}): this editor is another release than the one that compiled it; update whichever is older`,
    );
  }
  return kept.doc;
}

/** A saved flow's canvas: its text compiled ({@link keptDocument}); a draft whose text doesn't
 *  compile opens as its text alone, for its author to finish. */
export function savedDocument(text: string, layout?: Layout | null): FlowDocument {
  try {
    return keptDocument(text, layout);
  } catch {
    return { nodes: [], edges: [], source: text } as unknown as FlowDocument;
  }
}

/** {@link keptDocument}, compiled off the page's thread (compiler.ts) and once per text: who asks
 *  for the same text and layout again (the status tab, then the editor) gets the one result.
 *  `flow` names it for the indicator. The document is shared by all who ask: read, not changed.
 *  `held`: `checked` (any canvas that can be edited, saved or sent: its text is taken first), or
 *  `steps` for a canvas that is only read and is held to `unit`, the code the server runs. */
export async function keptDocumentLater(text: string, layout?: Layout | null, unit?: string | null, asked: Asked = {}, held: Held = "checked"): Promise<FlowDocument> {
  // Before its text is checked, only a canvas held to the code the server runs: any other waits.
  const c = await compiled(text, layout ?? null, asked, unit ? held : "checked");
  if (!c.ok) throw new Error(c.error);
  if (c.kept_error !== null || c.unit === null) throw new Error(c.kept_error ?? "the text has no unit");
  if (unit && c.unit !== unit) {
    throw new Error(
      `its text compiles here to other code (${c.unit.slice(0, 12)}) than it runs (${unit.slice(0, 12)}): this editor is another release than the one that compiled it; update whichever is older`,
    );
  }
  return c.doc;
}

/** `doc` when the text it was compiled from is taken (asked for now, or already had), else
 *  null: what a canvas drawn from its steps alone ({@link keptDocumentLater}, `steps`) passes
 *  before it may be edited. A document that keeps no text was not compiled from one. */
export async function takenDocument(doc: FlowDocument | null, asked: Asked = {}): Promise<FlowDocument | null> {
  const text = (doc as { source?: string | null } | null)?.source;
  if (!doc || typeof text !== "string") return doc;
  try {
    return (await requestVerdict(text, asked).promise).ok ? doc : null;
  } catch (e) {
    // The compiler failing is not a text refused: said, where the canvas was to be edited.
    if (e instanceof CompilerFailed) throw e;
    return null;
  }
}

/** {@link savedDocument}, compiled off the page's thread. */
export async function savedDocumentLater(text: string, layout?: Layout | null, asked: Asked = {}): Promise<FlowDocument> {
  try {
    return await keptDocumentLater(text, layout, null, asked);
  } catch (e) {
    // The compiler failing is not a flow without a canvas: said, where the flow is opened.
    if (e instanceof CompilerFailed) throw e;
    return { nodes: [], edges: [], source: text } as unknown as FlowDocument;
  }
}

/** What keeping `canvas` (a flow document with its `trace`) sends: `text` (as typed, or the canvas
 *  printed), and the canvas's layout. The text must be the canvas's code: when it compiles to
 *  other code than `unit` (the canvas's, when it has one), the canvas can't be kept as text, and
 *  this throws saying so: nothing is sent that would come back as another flow. */
export function flowToKeep(canvas: FlowDocument, text: string, unit: string | null): KeptFlow {
  return keptAs(kept_layout_of(canvas, text) as Kept, text, unit);
}

/** {@link flowToKeep} off the page's thread (compiler.ts), from the text's one compile and its
 *  one check: nothing is kept or deployed of a text not checked, so this waits for the verdict
 *  (already had, being worked out, or asked for now) and throws what it refuses the text with;
 *  the layout is then read off the canvas beside the text's steps, not from a compile of its
 *  own. `asked.flow` names it for the indicator. */
export async function flowToKeepLater(canvas: FlowDocument, text: string, unit: string | null, asked: Asked = {}): Promise<KeptFlow> {
  const verdict = await requestVerdict(text, asked).promise;
  if (!verdict.ok) throw new Error(verdict.error);
  const kept = await requestKept<Kept>(() => canvas, text, () => keptFrom(canvas, text), asked).promise;
  return keptAs(kept, text, unit);
}

/** What the worker's `keep` answers, here (where there are no workers). */
function keptFrom(canvas: FlowDocument, text: string): Kept {
  const c = requestCompiled(text, null).value!;
  if (!c.ok) throw new Error(c.error);
  if (c.kept_error !== null || c.unit === null) throw new Error(c.kept_error ?? "the text has no unit");
  return kept_layout_from(canvas, c.unit, c.doc) as Kept;
}

type Kept = { unit: string; layout: Layout | null };

function keptAs(kept: Kept, text: string, unit: string | null): KeptFlow {
  if (unit && kept.unit !== unit) {
    throw new Error(
      `this canvas can't be written as text that runs as drawn: its text compiles to other code (${kept.unit.slice(0, 12)}) than the canvas (${unit.slice(0, 12)}). Open the text pane to see what it writes, and change the canvas or the text so they agree.`,
    );
  }
  return { text, layout: kept.layout };
}
