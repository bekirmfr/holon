// The flow's text beside its canvas (docs/L4s/text-pane-L4.md): a CodeMirror editor whose every
// answer is the language's, through the bridge (holonText.ts → holon-author's editing.rs, as
// `holon lsp` gives them): the colours, each mistake where `holon check` says it is, hover,
// completion, and Format as `holon fmt` writes. What the text does to the canvas is App's
// (useTextPane.ts); this is the editor. It also shows what the canvas links to it
// (docs/L4s/text-graph-link-L4.md): the ranges of the nodes picked there, and in view mode the
// run: what didn't run dimmed, the step marked, values in notes beside what made them.

import { useEffect, useRef, useState, type PointerEvent as ReactPointerEvent } from "react";
import { Annotation, ChangeSet, Compartment, EditorState, Facet, Prec, RangeSetBuilder, StateEffect, StateField, Transaction, type ChangeDesc, type TransactionSpec } from "@codemirror/state";
import {
  Decoration,
  EditorView,
  ViewPlugin,
  WidgetType,
  drawSelection,
  highlightActiveLine,
  hoverTooltip,
  keymap,
  lineNumbers,
  type Command,
  type DecorationSet,
  type KeyBinding,
  type ViewUpdate,
} from "@codemirror/view";
import { defaultKeymap, history, historyKeymap, indentWithTab, isolateHistory, redoDepth, undoDepth } from "@codemirror/commands";
import { autocompletion, completionKeymap, type CompletionContext, type CompletionResult } from "@codemirror/autocomplete";
import { linter, lintGutter } from "@codemirror/lint";
import { highlightSelectionMatches, search, searchKeymap } from "@codemirror/search";
import { foldGutter, foldKeymap, foldService, matchBrackets } from "@codemirror/language";
import { useDark } from "./look";
import { WORDS } from "./compilingWords";
import type { Inspected, TextRange } from "./holonText";
import { requestChecked, requestColours, requestCompletions, requestFormatted, requestHover, requestInspected, when, type Colours, type Compiled, type Handle } from "./compiler";

/** A change that came from outside the pane (the canvas, a tab switch): not the person typing. */
const outside = Annotation.define<boolean>();
/** The cursor put somewhere from outside the pane (a row of the statement graph picked): told as
 *  the person's own move, though the pane has no focus. */
const placed = Annotation.define<boolean>();

/** Whether the pane takes edits: read only in view mode, and while the text is not the canvas's
 *  (useTextPane's `readOnly`). A compartment is the state's: one serves every pane. */
const takesEdits = new Compartment();
/** Told of each edit the pane did not take because it is read only. */
const onDroppedEdit = Facet.define<() => void, () => void>({ combine: (fs) => () => fs.forEach((f) => f()) });
const dropped = (view: EditorView) => view.state.facet(onDroppedEdit)();

// An edit the pane does not take is said, whichever way it came; read only, CodeMirror drops each
// without a word. Two ways in, between them every edit: what the browser hands the pane (typing,
// Enter, its own undo, a paste, a cut, a drop: as events, seen here before CodeMirror's own
// handlers drop them) and the pane's own keys (Backspace, Delete, Tab, undo, redo: commands that
// edit nothing while it is read only, and would edit were it taking edits). Format says it where
// it stops (`format`).
const droppedEdits = Prec.highest(
  EditorView.domEventHandlers({
    beforeinput: (e, view) => {
      // Every input type is an edit; an undo or redo only where there is one to make.
      const edits = e.inputType === "historyUndo" ? undoDepth(view.state) > 0 : e.inputType === "historyRedo" ? redoDepth(view.state) > 0 : true;
      if (view.state.readOnly && edits) dropped(view);
      return false;
    },
    paste: (e, view) => {
      if (view.state.readOnly && (e.clipboardData ? e.clipboardData.getData("text/plain") !== "" || e.clipboardData.getData("text/uri-list") !== "" : true)) dropped(view);
      return false;
    },
    // A cut with nothing selected takes the line.
    cut: (_, view) => {
      if (view.state.readOnly && view.state.doc.length > 0) dropped(view);
      return false;
    },
    drop: (e, view) => {
      if (view.state.readOnly && e.dataTransfer && (e.dataTransfer.files.length > 0 || e.dataTransfer.getData("Text") !== "")) dropped(view);
      return false;
    },
  }),
);

/** Whether a key's command, which did nothing, would change the text were the pane taking edits:
 *  run on the pane as it would be then, nothing it dispatches applied. */
function wouldEdit(view: EditorView, run: Command): boolean {
  const state = view.state.update({ effects: takesEdits.reconfigure(EditorState.readOnly.of(false)) }).state;
  let edits = false;
  const dispatch = (...given: (Transaction | TransactionSpec)[]) => {
    const trs = given.every((g) => g instanceof Transaction) ? (given as Transaction[]) : [state.update(...(given as TransactionSpec[]))];
    edits ||= trs.some((tr) => tr.docChanged);
  };
  const probe = new Proxy(view, { get: (v, k) => (k === "state" ? state : k === "dispatch" ? dispatch : Reflect.get(v, k)) });
  try {
    run(probe);
  } catch {
    return false;
  }
  return edits;
}

/** The pane's keys, each saying when its edit was not taken. */
function saying(bindings: readonly KeyBinding[]): KeyBinding[] {
  const say = (run: Command | undefined): Command | undefined =>
    run &&
    ((view) => {
      if (run(view)) return true;
      if (view.state.readOnly && wouldEdit(view, run)) dropped(view);
      return false;
    });
  return bindings.map((b) => ({ ...b, run: say(b.run), shift: say(b.shift) }));
}

/** Markdown as the language's answers write it (code blocks, `code`, **bold**), into `el`. */
export function markdownInto(el: HTMLElement, md: string) {
  const parts = md.split(/```[a-z]*\n?/);
  parts.forEach((part, i) => {
    if (i % 2 === 1) {
      const pre = document.createElement("pre");
      pre.textContent = part.replace(/\n$/, "");
      el.appendChild(pre);
      return;
    }
    for (const para of part.split(/\n{2,}|\n/).filter((p) => p.trim() !== "")) {
      const p = document.createElement("p");
      for (const bit of para.split(/(`[^`]*`|\*\*[^*]*\*\*)/)) {
        if (bit.startsWith("`") && bit.endsWith("`") && bit.length > 1) {
          const c = document.createElement("code");
          c.textContent = bit.slice(1, -1);
          p.appendChild(c);
        } else if (bit.startsWith("**") && bit.endsWith("**") && bit.length > 3) {
          const b = document.createElement("strong");
          b.textContent = bit.slice(2, -2);
          p.appendChild(b);
        } else if (bit) p.appendChild(document.createTextNode(bit));
      }
      el.appendChild(p);
    }
  });
}

const marks = new Map<string, Decoration>();
const mark = (cls: string) => {
  let m = marks.get(cls);
  if (!m) marks.set(cls, (m = Decoration.mark({ class: `hl-tok-${cls}` })));
  return m;
};

/** The colours of a text came (off the page's thread): the view draws them. */
const coloured = StateEffect.define<null>();
/** How long typing pauses before the colours are asked for again. */
const COLOUR_PAUSE_MS = 60;

// The colours (the language's, through the bridge), worked out off the page's thread and drawn
// for the lines in view only. A key draws nothing again: the marks in view move with the text,
// and the text's colours are asked for after a short pause; the newest answer wins. Until it
// comes, what was coloured stays coloured as it was, moved to where the text now has it.
const colours = ViewPlugin.fromClass(
  class {
    decorations: DecorationSet = Decoration.none;
    /** The last colours had, and the changes made to the text since they were asked for. */
    had: Colours | null = null;
    since: ChangeDesc | null = null;
    asked: Handle<Colours> | null = null;
    askedSince: ChangeDesc | null = null;
    timer: ReturnType<typeof setTimeout> | null = null;
    gone = false;
    constructor(readonly view: EditorView) {
      this.ask(true);
    }
    update(u: ViewUpdate) {
      if (u.docChanged) {
        this.decorations = this.decorations.map(u.changes);
        this.since = this.since ? this.since.composeDesc(u.changes.desc) : u.changes.desc;
        if (this.askedSince) this.askedSince = this.askedSince.composeDesc(u.changes.desc);
        if (this.timer) clearTimeout(this.timer);
        this.timer = setTimeout(() => this.ask(false), COLOUR_PAUSE_MS);
      }
      if (u.viewportChanged || u.transactions.some((t) => t.effects.some((e) => e.is(coloured)))) this.decorations = this.draw();
    }
    ask(first: boolean) {
      this.timer = null;
      if (this.gone) return;
      this.asked?.release();
      const h = requestColours(this.view.state.doc.toString());
      this.asked = h;
      // The changes typed while it is worked out: its places are the text's as asked.
      this.askedSince = null;
      const now = h.done;
      when(h, (c) => {
        if (this.asked !== h || this.gone) return;
        this.asked = null;
        this.had = c;
        this.since = this.askedSince;
        this.askedSince = null;
        // Had at once (no workers): drawn here; else the view is told to draw.
        if (now && first) this.decorations = this.draw();
        else this.view.dispatch({ effects: coloured.of(null) });
      });
      if (!now) this.askedSince = ChangeSet.empty(this.view.state.doc.length).desc;
    }
    /** The marks of the lines in view, from the colours had, each moved through what was typed since. */
    draw(): DecorationSet {
      const c = this.had;
      if (!c) return Decoration.none;
      const b = new RangeSetBuilder<Decoration>();
      const n = c.spans.length / 3;
      const end = this.view.state.doc.length;
      const back = this.since?.invertedDesc ?? null;
      let last = 0;
      for (const { from, to } of this.view.visibleRanges) {
        // Where the view's start was in the text the colours are of; then the first stretch from there.
        const was = back ? back.mapPos(from, -1) : from;
        let lo = 0;
        let hi = n;
        while (lo < hi) {
          const mid = (lo + hi) >> 1;
          if (c.spans[mid * 3 + 1] <= was) lo = mid + 1;
          else hi = mid;
        }
        for (let i = lo; i < n; i++) {
          const f = this.since ? this.since.mapPos(c.spans[i * 3], 1) : c.spans[i * 3];
          const t = this.since ? this.since.mapPos(c.spans[i * 3 + 1], -1) : c.spans[i * 3 + 1];
          if (f >= to) break;
          if (t > f && f >= last && t <= end) {
            b.add(f, t, mark(c.classes[c.spans[i * 3 + 2]] ?? "none"));
            last = t;
          }
        }
      }
      return b.finish();
    }
    destroy() {
      this.gone = true;
      if (this.timer) clearTimeout(this.timer);
      this.asked?.release();
    }
  },
  { decorations: (v) => v.decorations },
);

/** A value beside the expression that made it, as the wire labels write it: not text, so it
 *  can't be selected, copied or saved. */
export type TextNote = { at: number; text: string; none: boolean };

class NoteWidget extends WidgetType {
  constructor(
    readonly text: string,
    readonly none: boolean,
  ) {
    super();
  }
  eq(other: NoteWidget) {
    return other.text === this.text && other.none === this.none;
  }
  toDOM() {
    const el = document.createElement("span");
    el.className = this.none ? "hl-text__value hl-text__value--none" : "hl-text__value";
    el.textContent = this.text;
    return el;
  }
  ignoreEvent() {
    return true;
  }
}

/** What the canvas links to the text: the ranges of the nodes picked there (their lines marked
 *  in the gutter's colour too), and in view mode the run. `reveal` is a range to scroll to, once
 *  per `revealSerial`: centred, or (`revealNear`, a node clicked on the canvas) only as far as
 *  brings it into view, so a range already showing doesn't move. */
export type TextLinked = { marks: TextRange[]; dims: TextRange[]; step: TextRange | null; reveal: TextRange | null; revealSerial: number; revealNear: boolean; notes: TextNote[] };
const NOTHING_LINKED: TextLinked = { marks: [], dims: [], step: null, reveal: null, revealSerial: 0, revealNear: false, notes: [] };

const PICKED_LINE = Decoration.line({ class: "hl-text__picked" });
const MARK = Decoration.mark({ class: "hl-text__mark" });
const DIM = Decoration.mark({ class: "hl-text__dim" });
const STEP = Decoration.mark({ class: "hl-text__step" });

const setLinked = StateEffect.define<TextLinked>();
const linked = StateField.define<DecorationSet>({
  create: () => Decoration.none,
  update(d, tr) {
    for (const e of tr.effects) {
      if (!e.is(setLinked)) continue;
      const doc = tr.state.doc;
      const fits = (r: TextRange) => r.from >= 0 && r.to <= doc.length && r.to > r.from;
      const ds = [];
      for (const r of e.value.marks.filter(fits)) {
        ds.push(MARK.range(r.from, r.to));
        for (let l = doc.lineAt(r.from).number; l <= doc.lineAt(r.to).number; l++) ds.push(PICKED_LINE.range(doc.line(l).from));
      }
      for (const r of e.value.dims.filter(fits)) ds.push(DIM.range(r.from, r.to));
      if (e.value.step && fits(e.value.step)) ds.push(STEP.range(e.value.step.from, e.value.step.to));
      for (const n of e.value.notes) {
        if (n.at >= 0 && n.at <= doc.length) ds.push(Decoration.widget({ widget: new NoteWidget(n.text, n.none), side: 1 }).range(n.at));
      }
      return Decoration.set(ds, true);
    }
    return d.map(tr.changes);
  },
  provide: (f) => EditorView.decorations.from(f),
});

/** The compile each pane's mistakes wait on: asked for again, the one before is let go, so a
 *  text typed over is not compiled on for its mistakes (compiler.ts: the latest wins). */
const checking = new WeakMap<EditorView, Handle<Compiled>>();

// The text's mistakes, from the one compile of it every pane shares (compiler.ts), off the page's
// thread: the same compile the canvas is drawn from and Problems lists.
const mistakes = linter(
  async (view) => {
    checking.get(view)?.release();
    const text = view.state.doc.toString();
    // Its steps apart from its check: what is typed is drawn before it is checked (useTextPane.ts).
    const h = requestChecked(text, undefined, { apart: true });
    checking.set(view, h);
    let found: Compiled;
    try {
      found = await h.promise;
    } catch {
      // Let go for a newer text, or the compiler stopped: nothing to mark from this one.
      return [];
    }
    // Typed on while it compiled: these are another text's places.
    if (view.state.doc.length !== text.length || view.state.doc.toString() !== text) return [];
    const length = view.state.doc.length;
    return found.mistakes.map((m) => ({
      from: Math.min(m.from, length),
      // A mistake at a point is shown on the character there.
      to: Math.min(Math.max(m.to, m.from + 1), length),
      severity: "error" as const,
      message: m.message,
      source: "holon",
    }));
  },
  { delay: 250 },
);

/** Folding by what a line leaves open at its end (`{`, `[`, `(`) to where it closes: the text has
 *  no syntax tree, so its brackets are matched as written. */
const braces = foldService.of((state, from) => {
  const line = state.doc.lineAt(from);
  const open = line.text.trimEnd();
  if (!/[{[(]$/.test(open)) return null;
  const at = line.from + open.length - 1;
  const m = matchBrackets(state, at, 1);
  if (!m?.matched || !m.end || state.doc.lineAt(m.end.from).number === line.number) return null;
  return { from: at + 1, to: m.end.from };
});

/** Find and replace (Ctrl+F; the selection is what is looked for), with Ctrl+D left to deploy. */
const finding = [search({ top: true }), highlightSelectionMatches(), keymap.of(saying(searchKeymap.filter((k) => k.key !== "Mod-d")))];

const hover = hoverTooltip(async (view, pos) => {
  const said = await requestHover(view.state.doc.toString(), pos).promise.catch(() => null);
  if (!said) return null;
  return {
    pos: said.from,
    end: said.to,
    above: true,
    create() {
      const dom = document.createElement("div");
      dom.className = "hl-text__said";
      markdownInto(dom, said.text);
      return { dom };
    },
  };
});

const TYPE = { keyword: "keyword", function: "function", variable: "variable", module: "namespace", member: "property" } as const;

type Offered = { label: string; kind: keyof typeof TYPE; detail: string; doc: string | null };

async function complete(ctx: CompletionContext): Promise<CompletionResult | null> {
  // A text that takes no edit offers nothing to put in it.
  if (ctx.state.readOnly) return null;
  const word = ctx.matchBefore(/[A-Za-z_][A-Za-z0-9_]*/);
  const afterDot = ctx.state.sliceDoc(ctx.pos - 1, ctx.pos) === ".";
  if (!word && !afterDot && !ctx.explicit) return null;
  const offered = await requestCompletions<Offered>(ctx.state.doc.toString(), ctx.pos).promise.catch(() => [] as Offered[]);
  if (offered.length === 0 || ctx.aborted) return null;
  return {
    from: word ? word.from : ctx.pos,
    options: offered.map((o) => ({
      label: o.label,
      type: TYPE[o.kind],
      detail: o.detail,
      info: o.doc
        ? () => {
            const dom = document.createElement("div");
            dom.className = "hl-text__said";
            markdownInto(dom, o.doc!);
            return dom;
          }
        : undefined,
    })),
    validFor: /^[A-Za-z0-9_]*$/,
  };
}

/** The editor's look: the tokens do the colours; `dark` is CodeMirror's own (its defaults and
 *  what extensions read), set as the editor is. */
const theme = (dark: boolean) => EditorView.theme(
  {
    "&": { height: "100%", fontSize: "12.5px", background: "var(--bg)", color: "var(--ink)" },
    ".cm-scroller": { fontFamily: "var(--mono)", lineHeight: "1.55" },
    ".cm-content": { caretColor: "var(--accent)" },
    ".cm-gutters": { background: "var(--surface-2)", color: "var(--faintest)", border: "none", borderRight: "1px solid var(--border)" },
    ".cm-activeLine": { background: "color-mix(in srgb, var(--ink) 3%, transparent)" },
    ".cm-activeLineGutter": { background: "color-mix(in srgb, var(--ink) 3%, transparent)", color: "var(--faint)" },
    "&.cm-focused .cm-selectionBackground, .cm-selectionBackground, ::selection": { background: "var(--sel) !important" },
    ".cm-tooltip": { background: "var(--surface)", border: "1px solid var(--border-strong)", color: "var(--ink)", borderRadius: "6px" },
    ".cm-tooltip-autocomplete ul li[aria-selected]": { background: "var(--sel)", color: "var(--ink)" },
    ".cm-completionDetail": { color: "var(--faint)", fontStyle: "normal", marginLeft: "8px" },
    ".cm-diagnostic-error": { borderLeft: "3px solid var(--bad)" },
    ".cm-lintRange-error": { backgroundImage: "none", textDecoration: "underline wavy var(--bad)", textUnderlineOffset: "3px" },
  },
  { dark },
);

/** What the command palette (`:12`, `:fmt`), the bar's Format, Problems (a mistake's line, at
 *  `at` in it) and the statement graph (a row picked: its mark) ask of the text pane. */
export type TextAsk = { do: "line"; line: number; at?: number } | { do: "format" } | { do: "select"; from: number; to: number } | { do: "back"; text: string };

/** Ask the open text pane to go to a line or format; false when no pane is open to take it. */
export function askText(ask: TextAsk): boolean {
  return !window.dispatchEvent(new CustomEvent<TextAsk>("holon:text", { detail: ask, cancelable: true }));
}

/** Format the text as `holon fmt` writes it, off the page's thread; `said` hears false (and the
 *  text stays as it was) when it has a mistake. A text typed on meanwhile is left as typed. */
function format(view: EditorView, said: (ok: boolean) => void) {
  // A text that takes no edit (in view; while the canvas is written as text) is not formatted.
  if (view.state.readOnly) return dropped(view);
  const text = view.state.doc.toString();
  when(
    requestFormatted(text),
    (formatted) => {
      if (view.state.doc.toString() !== text || view.state.readOnly) return;
      if (formatted !== text) view.dispatch({ changes: { from: 0, to: view.state.doc.length, insert: formatted }, userEvent: "format" });
      said(true);
    },
    () => said(false),
  );
}

export function TextPane({
  text,
  readOnly,
  deployed = false,
  onEdit,
  onRetry,
  onBack,
  onDropped,
  linked: link = NOTHING_LINKED,
  onCursor,
  onInspect,
  onCaret,
  status,
  width,
  onWidth,
  onClose,
}: {
  /** The text to show: when it changes from what the pane holds, it replaces it. */
  text: string;
  readOnly: boolean;
  /** The deployed version is shown (view mode): said beside the title. */
  deployed?: boolean;
  /** Each change the person makes, with the whole text; `formatted` when it is Format's (the
   *  canonical form, nothing half typed in it). */
  onEdit: (text: string, formatted: boolean) => void;
  /** Given when the compiler failed on what was typed: asks it again (a button in the status). */
  onRetry?: () => void;
  /** Given when what was typed was not taken: lets it go, for the text taken last. */
  onBack?: () => void;
  /** An edit the pane did not take, it being read only: told of each (typed, pasted, cut,
   *  dropped, undone, formatted). */
  onDropped?: () => void;
  /** What the canvas links to the text: the ranges of what is picked there, and the run. */
  linked?: TextLinked;
  /** Where the cursor moved to, by the person (an offset), and where its selection starts. */
  onCursor: (offset: number, anchor?: number) => void;
  /** The name at the cursor (its hover, forms and example), for the Inspector; null once the
   *  pane closes. */
  onInspect?: (said: Inspected | null) => void;
  /** Where the cursor is (an offset), as it moves, by the person or a row picked; null once the
   *  pane closes. */
  onCaret?: (offset: number | null) => void;
  /** A line above the text: what the canvas shows, what a change cost. */
  status: string;
  width: number;
  onWidth: (w: number) => void;
  onClose: () => void;
}) {
  const host = useRef<HTMLDivElement>(null);
  const view = useRef<EditorView | null>(null);
  const look = useRef(new Compartment());
  const dark = useDark();
  const handlers = useRef({ onEdit, onCursor, onInspect, onCaret, onDropped });
  handlers.current = { onEdit, onCursor, onInspect, onCaret, onDropped };
  const [formatError, setFormatError] = useState("");
  const inspecting = useRef<Handle<unknown> | null>(null);

  useEffect(() => {
    const v = new EditorView({
      parent: host.current!,
      state: EditorState.create({
        doc: text,
        extensions: [
          lineNumbers(),
          history(),
          drawSelection(),
          highlightActiveLine(),
          lintGutter(),
          foldGutter(),
          braces,
          ...finding,
          colours,
          // After the colours: a later source's marks wrap an earlier's, so each range is one element.
          linked,
          mistakes,
          hover,
          autocompletion({ override: [complete], icons: false }),
          keymap.of(saying([{ key: "Shift-Alt-f", run: (view) => (format(view, (ok) => setFormatError(ok ? "" : "it has a mistake: fix it, then format")), true) }, indentWithTab, ...completionKeymap, ...historyKeymap, ...foldKeymap, ...defaultKeymap])),
          // Read only still takes a cursor: in view mode it picks the node under it.
          takesEdits.of(EditorState.readOnly.of(readOnly)),
          droppedEdits,
          onDroppedEdit.of(() => handlers.current.onDropped?.()),
          EditorView.updateListener.of((u) => {
            if (u.docChanged && !u.transactions.some((t) => t.annotation(outside))) {
              setFormatError("");
              handlers.current.onEdit(u.state.doc.toString(), u.transactions.some((t) => t.isUserEvent("format")));
            }
            const moved = u.view.hasFocus || u.transactions.some((t) => t.annotation(placed));
            if (u.selectionSet && moved && !u.docChanged) handlers.current.onCursor(u.state.selection.main.head, u.state.selection.main.anchor);
            // The name at the cursor, for the Inspector; the last one stays while it is elsewhere.
            if ((u.selectionSet || u.docChanged) && moved) {
              handlers.current.onCaret?.(u.state.selection.main.head);
              // Asked off the page's thread; the cursor moved on, the answer is another place's.
              inspecting.current?.release();
              const h = requestInspected(u.state.doc.toString(), u.state.selection.main.head);
              inspecting.current = h;
              when(h, (said) => {
                if (inspecting.current !== h) return;
                inspecting.current = null;
                if (said) handlers.current.onInspect?.(said as Inspected);
              });
            }
          }),
          look.current.of(theme(dark)),
          EditorView.contentAttributes.of({ "aria-label": "the flow as text" }),
        ],
      }),
    });
    view.current = v;
    return () => {
      inspecting.current?.release();
      checking.get(v)?.release();
      v.destroy();
      view.current = null;
      handlers.current.onInspect?.(null);
      handlers.current.onCaret?.(null);
    };
    // The editor is made once; what changes reaches it through the effects below.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  useEffect(() => {
    const v = view.current;
    if (!v || v.state.doc.toString() === text) return;
    v.dispatch({
      changes: { from: 0, to: v.state.doc.length, insert: text },
      annotations: [outside.of(true), Transaction.addToHistory.of(false)],
    });
  }, [text]);

  // Asked from outside (askText): a line gone to, the text formatted, a row's mark selected.
  useEffect(() => {
    const onAsk = (e: Event) => {
      const v = view.current;
      if (!v) return;
      e.preventDefault();
      const ask = (e as CustomEvent<TextAsk>).detail;
      if (ask.do === "format") {
        format(v, (ok) => setFormatError(ok ? "" : "it has a mistake: fix it, then format"));
        return;
      }
      // Back to the text taken last (useTextPane's `back`): not an edit of the person's (nothing
      // is asked for it), but a step of the pane's own history, alone: one undo brings what was
      // typed back, as an edit.
      if (ask.do === "back") {
        setFormatError("");
        if (v.state.doc.toString() !== ask.text) v.dispatch({ changes: { from: 0, to: v.state.doc.length, insert: ask.text }, annotations: [outside.of(true), isolateHistory.of("full")] });
        return;
      }
      // A row picked: its mark selected and in view, the focus left where it is (on the row, so
      // Enter opens it).
      if (ask.do === "select") {
        const end = v.state.doc.length;
        const anchor = Math.min(ask.from, end);
        v.dispatch({ selection: { anchor, head: Math.min(Math.max(ask.to, anchor), end) }, effects: EditorView.scrollIntoView(anchor, { y: "center" }), annotations: placed.of(true) });
        return;
      }
      const line = v.state.doc.line(Math.min(ask.line, v.state.doc.lines));
      const anchor = ask.at !== undefined && ask.at >= line.from && ask.at <= line.to ? ask.at : line.from;
      v.dispatch({ selection: { anchor }, effects: EditorView.scrollIntoView(anchor, { y: "center" }) });
      v.focus();
    };
    window.addEventListener("holon:text", onAsk);
    return () => window.removeEventListener("holon:text", onAsk);
  }, []);

  useEffect(() => {
    view.current?.dispatch({ effects: takesEdits.reconfigure(EditorState.readOnly.of(readOnly)) });
  }, [readOnly]);

  useEffect(() => {
    view.current?.dispatch({ effects: look.current.reconfigure(theme(dark)) });
  }, [dark]);

  // After the text: a text replaced takes the ranges that go with it.
  const shownStep = useRef<string>("");
  const shownRevealSerial = useRef(-1);
  useEffect(() => {
    const v = view.current;
    if (!v) return;
    const at = link.step ? `${link.step.from}:${link.step.to}` : "";
    const stepScrolls = at !== "" && at !== shownStep.current ? [EditorView.scrollIntoView(link.step!.from, { y: "center" })] : [];
    shownStep.current = at;
    const revealScrolls = link.reveal && shownRevealSerial.current !== -1 && link.revealSerial !== shownRevealSerial.current ? [EditorView.scrollIntoView(link.reveal.from, link.revealNear ? { y: "nearest", yMargin: 48 } : { y: "center" })] : [];
    shownRevealSerial.current = link.revealSerial;
    v.dispatch({ effects: [setLinked.of(link), ...stepScrolls, ...revealScrolls] });
  }, [link, text]);

  // Dragging the pane's left edge sets its width.
  const onEdge = (e: ReactPointerEvent<HTMLDivElement>) => {
    e.preventDefault();
    const startX = e.clientX;
    const startW = width;
    const move = (m: PointerEvent) => onWidth(Math.max(260, Math.min(window.innerWidth * 0.7, startW + startX - m.clientX)));
    const up = () => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
    };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
  };

  const said = formatError || status;
  return (
    <div className="nodrag nowheel hl-text" role="region" aria-label="Text">
      <div className="hl-text__edge" onPointerDown={onEdge} title="drag to resize" />
      <div className="hl-text__head">
        <span className="hl-text__title">Text</span>
        <kbd className="hl-pane-key" aria-hidden="true">
          x
        </kbd>
        {deployed ? <span className="hl-text__note">the deployed version, read only</span> : null}
        <span style={{ flex: 1 }} />
        <button className="hl-text__button" onClick={onClose} title="close the text" aria-label="close the text">
          ×
        </button>
      </div>
      {said ? (
        <div className="hl-text__status" role="status">
          {said}
          {onRetry && !formatError ? (
            <button className="hl-text__button hl-text__again" onClick={onRetry}>
              {WORDS.again}
            </button>
          ) : null}
          {onBack ? (
            <button className="hl-text__button hl-text__again" onClick={onBack}>
              {WORDS.back}
            </button>
          ) : null}
        </div>
      ) : null}
      <div className="hl-text__editor" ref={host} />
    </div>
  );
}
