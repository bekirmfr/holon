// A locked graph takes no edit, by any route (lockedGraph.ts).
//
// Guards: while typed code is ahead of the graph ("The graph is locked until the mistake in your
// code is fixed.", and while typed code is worked on), nothing a person does on the graph changes
// it: not through the mouse, not through the keyboard, not through a field's own change.
//
// Why: the lock held the mouse off by styles and checked the page's own actions one by one; a
// node's fields wrote to the graph unchecked. Tab reached the request node's path field, a
// letter typed there changed the route, and when the mistake in the code was fixed the code was
// laid over the graph and the change was gone without a word (seen live, 2026-12-07).
//
// If it fails: a graph that says it is locked takes an edit, which is then silently dropped.

import { act, useState } from "react";
import { createRoot } from "react-dom/client";
import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { afterEach, beforeAll, describe, expect, it } from "vitest";
import { applyEdgeChanges, applyNodeChanges, ReactFlow, ReactFlowProvider, type Edge, type EdgeChange, type NodeChange } from "@xyflow/react";
import { PrimitiveNode, type PrimitiveData, type PrimitiveNodeType } from "./PrimitiveNode";
import { initSync } from "../wasm/holon_wasm";
import { holdOff, LOCKED_PARTS, LOOKING, lookingOnly, whenFree } from "./lockedGraph";

// A request node works out its ports again when a param changes: the real core does that.
initSync({ module: readFileSync(join(process.cwd(), "wasm", "holon_wasm_bg.wasm")) });

const src = join(process.cwd(), "src");
const read = (f: string) => readFileSync(join(src, f), "utf8");

beforeAll(() => {
  globalThis.ResizeObserver ??= class {
    observe() {}
    unobserve() {}
    disconnect() {}
  } as unknown as typeof ResizeObserver;
  (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
});

let container: HTMLDivElement | null = null;
let unmount: (() => void) | null = null;
afterEach(() => {
  act(() => unmount?.());
  unmount = null;
  container?.remove();
  container = null;
});

describe("of the changes the graph library hands the page, a locked graph takes only the ones that look", () => {
  // Every kind there is: a kind the library adds does not compile here until it is placed.
  const NODE_KINDS: Record<NodeChange["type"], NodeChange> = {
    add: { type: "add", item: { id: "new", position: { x: 0, y: 0 }, data: {} } },
    remove: { type: "remove", id: "n" },
    replace: { type: "replace", id: "n", item: { id: "n", position: { x: 0, y: 0 }, data: { changed: true } } },
    position: { type: "position", id: "n", position: { x: 9, y: 9 } },
    dimensions: { type: "dimensions", id: "n", dimensions: { width: 10, height: 10 } },
    select: { type: "select", id: "n", selected: true },
  };
  const EDGE_KINDS: Record<EdgeChange["type"], EdgeChange> = {
    add: { type: "add", item: { id: "new", source: "a", target: "b" } },
    remove: { type: "remove", id: "e" },
    replace: { type: "replace", id: "e", item: { id: "e", source: "a", target: "c" } },
    select: { type: "select", id: "e", selected: true },
  };
  for (const [of, kinds] of [
    ["a node", NODE_KINDS],
    ["a wire", EDGE_KINDS],
  ] as const)
    for (const [kind, change] of Object.entries(kinds))
      it(`${of}'s "${kind}" ${LOOKING.includes(kind) ? "passes" : "is refused"}`, () => {
        expect(lookingOnly([change])).toEqual(LOOKING.includes(kind) ? [change] : []);
      });

  it("only what is selected and what size a node measured count as looking", () => {
    expect(LOOKING).toEqual(["select", "dimensions"]);
  });
});

describe("a write of the page's own is refused while locked", () => {
  it("and made when free", () => {
    let locked = true;
    const made: number[] = [];
    const write = whenFree(
      () => locked,
      (n: number) => void made.push(n),
    );
    write(1);
    locked = false;
    write(2);
    expect(made).toEqual([2]);
  });
});

// The real node, in a real graph wired as the page wires it (the changes it is handed pass
// through `lookingOnly` while locked): every control the node has is used, each the way a
// person or a script would.
describe("every control of a node, used while the graph is locked, changes nothing", () => {
  const port = (name: string) => ({ name, ty: "Text" }) as PrimitiveData["inputs"][number];
  const NODES: [string, PrimitiveData][] = [
    [
      "a request (a list to pick from, a field to type in)",
      {
        name: "request",
        body: { kind: "Template" },
        inputs: [],
        outputs: [{ name: "request", ty: "Record" }],
        params: [
          { name: "method", kind: "Frozen", value: "GET" },
          { name: "path", kind: "Frozen", value: "/hello/:name" },
        ] as PrimitiveData["params"],
        variadic: false,
        minInputs: 0,
      },
    ],
    [
      "a concat with a port more than it needs (ports added and taken away)",
      { name: "concat", body: { kind: "Primitive" }, inputs: [port("a"), port("b"), port("c")], outputs: [port("out")], params: [], variadic: true, minInputs: 2 },
    ],
  ];

  let shown: { nodes: PrimitiveNodeType[]; edges: Edge[] } = { nodes: [], edges: [] };
  function Graph({ data, locked }: { data: PrimitiveData; locked: boolean }) {
    const [nodes, setNodes] = useState<PrimitiveNodeType[]>([
      { id: "n", type: "primitive", position: { x: 0, y: 0 }, data },
      { id: "from", type: "primitive", position: { x: -300, y: 0 }, data: { name: "const", body: { kind: "Primitive" }, inputs: [], outputs: [port("text")], params: [], variadic: false, minInputs: 0 } },
    ]);
    const [edges, setEdges] = useState<Edge[]>(data.inputs.map((p) => ({ id: `e-${p.name}`, source: "from", sourceHandle: "text", target: "n", targetHandle: p.name })));
    shown = { nodes, edges };
    return (
      <ReactFlow
        nodes={nodes}
        edges={edges}
        nodeTypes={{ primitive: PrimitiveNode }}
        onNodesChange={(cs: NodeChange<PrimitiveNodeType>[]) => setNodes((ns) => applyNodeChanges(locked ? lookingOnly(cs) : cs, ns))}
        onEdgesChange={(cs: EdgeChange<Edge>[]) => setEdges((es) => applyEdgeChanges(locked ? lookingOnly(cs) : cs, es))}
      />
    );
  }
  function render(data: PrimitiveData, locked: boolean): HTMLElement {
    container = document.createElement("div");
    container.style.width = "800px";
    container.style.height = "600px";
    document.body.appendChild(container);
    const root = createRoot(container);
    unmount = () => root.unmount();
    act(() => {
      root.render(
        <ReactFlowProvider>
          <Graph data={data} locked={locked} />
        </ReactFlowProvider>,
      );
    });
    const box = [...container.querySelectorAll<HTMLElement>(".react-flow__node")].find((n) => n.dataset.id === "n");
    if (!box) throw new Error("the node didn't render");
    return box;
  }
  /** What the graph says: each node's own data and each wire's ends (not where it is drawn, what
   *  is selected or what it measured). */
  const said = () => JSON.stringify({ nodes: shown.nodes.map((n) => [n.id, n.data]), edges: shown.edges.map((e) => [e.source, e.sourceHandle, e.target, e.targetHandle]) });
  const setter = (el: HTMLInputElement | HTMLSelectElement) => Object.getOwnPropertyDescriptor(Object.getPrototypeOf(el), "value")!.set!;
  /** Use every control in the node: pick another choice, type a letter and confirm, press every
   *  button. Answers how many were used, and how many of them changed what the graph says (one
   *  button can take back what another did, so each is looked at as it is used). */
  function useAll(box: HTMLElement): { used: number; changed: number } {
    let used = 0;
    let changed = 0;
    let was = said();
    const look = () => {
      used += 1;
      if (said() !== was) changed += 1;
      was = said();
    };
    for (const el of box.querySelectorAll<HTMLSelectElement>("select")) {
      const other = [...el.options].find((o) => o.value !== el.value);
      if (!other) continue;
      act(() => {
        setter(el).call(el, other.value);
        el.dispatchEvent(new Event("change", { bubbles: true }));
      });
      look();
    }
    for (const el of box.querySelectorAll<HTMLInputElement>("input")) {
      act(() => {
        el.focus();
        setter(el).call(el, `${el.value}x`);
        el.dispatchEvent(new Event("input", { bubbles: true }));
        el.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
        el.blur();
      });
      look();
    }
    // Buttons can change which buttons there are: each is looked up again, by its place.
    for (let i = 0; i < box.querySelectorAll("button").length; i++) {
      const b = box.querySelectorAll<HTMLButtonElement>("button")[i];
      if (b.disabled) continue;
      act(() => b.click());
      look();
    }
    return { used, changed };
  }

  for (const [what, data] of NODES) {
    it(`${what}: free, its controls change the graph (so the row below is not empty)`, () => {
      const box = render(data, false);
      const { used, changed } = useAll(box);
      expect(used).toBeGreaterThan(0);
      // Not every one: a node also has buttons that only show something.
      expect(changed).toBeGreaterThan(1);
    });
    it(`${what}: locked, they change nothing`, () => {
      const box = render(data, true);
      const before = said();
      const { used, changed } = useAll(box);
      expect(used).toBeGreaterThan(0);
      expect(changed).toBe(0);
      expect(said()).toBe(before);
    });
  }
});

describe("a locked part keeps no focus and takes no key; the rest of the page does", () => {
  function page(): HTMLElement {
    container = document.createElement("div");
    document.body.appendChild(container);
    container.addEventListener("focusin", holdOff, true);
    container.addEventListener("keydown", holdOff, true);
    return container;
  }
  /** An element matching `selector` (its last part; the parts before it as its parents), with a field in it. */
  function part(root: HTMLElement, selector: string): HTMLInputElement {
    let at = root;
    for (const piece of selector.split(" ")) {
      const el = document.createElement("div");
      el.className = piece.split(".").filter(Boolean).join(" ");
      at.appendChild(el);
      at = el;
    }
    const field = document.createElement("input");
    at.appendChild(field);
    return field;
  }

  for (const selector of LOCKED_PARTS)
    it(`${selector}: a field in it does not keep the focus, and a key pressed in it goes nowhere`, () => {
      const root = page();
      const field = part(root, selector);
      expect(field.closest(selector), "the test's own element matches the part").not.toBeNull();
      field.focus();
      expect(document.activeElement).not.toBe(field);
      let reached = false;
      root.addEventListener("keydown", () => (reached = true));
      const key = new KeyboardEvent("keydown", { key: "x", bubbles: true, cancelable: true });
      field.dispatchEvent(key);
      expect(key.defaultPrevented).toBe(true);
      expect(reached).toBe(false);
    });

  // The lock's own ways out, and the code, are outside every locked part.
  for (const selector of [".hl-behind", ".hl-text", ".cm-content", ".hl-canvas__flow .react-flow__panel.bottom.left"])
    it(`${selector}: keeps the focus and its keys`, () => {
      const root = page();
      const field = part(root, selector);
      field.focus();
      expect(document.activeElement).toBe(field);
      const key = new KeyboardEvent("keydown", { key: "x", bubbles: true, cancelable: true });
      field.dispatchEvent(key);
      expect(key.defaultPrevented).toBe(false);
    });
});

// The page's wiring, by reading it: the rows above hold the rule's pieces; these hold that the
// page uses them at every route, and that a new route does not go round them.
describe("the page sends every write to the graph through the lock", () => {
  const app = read("App.tsx");

  it("the styles hold the mouse off the very parts that keep no focus", () => {
    const rule = /((?:\.hl-work--text-ahead [^{]+?,?\s*)+)\{ pointer-events: none !important; \}/.exec(read("styles.css"));
    expect(rule, "the rule is there").not.toBeNull();
    const parts = rule![1].split(",").map((s) => s.trim().replace(/^\.hl-work--text-ahead /, ""));
    expect(parts).toEqual(LOCKED_PARTS);
  });

  it("the graph is handed the filtered changes, takes no focus while locked, and the locked parts are held off", () => {
    expect(app).toContain("onNodesChange={onNodesLooked}");
    expect(app).toContain("onEdgesChange={onEdgesLooked}");
    expect(app).toMatch(/const onNodesLooked = useCallback\(\(cs[^)]*\) => onNodesChange\(textAhead\.current \? lookingOnly\(cs\) : cs\)/);
    expect(app).toMatch(/const onEdgesLooked = useCallback\(\(cs[^)]*\) => onEdgesChange\(textAhead\.current \? lookingOnly\(cs\) : cs\)/);
    expect(app).toContain("nodesFocusable={!textPane.locked}");
    expect(app).toContain("edgesFocusable={!textPane.locked}");
    expect(app).toContain("onFocusCapture={textPane.locked ? holdOff : undefined} onKeyDownCapture={textPane.locked ? holdOff : undefined}");
    expect(app).toContain("textAhead.current = textPane.locked;");
  });

  it("the settings pane writes through the lock", () => {
    expect(app).toContain("const editSettings = useMemo(() => whenFree(() => textAhead.current, setSettings)");
    expect(app.match(/setSettings=\{[^}]*\}/g)).toEqual(["setSettings={editSettings}"]);
  });

  // Every line of the page that names the plain setters of the nodes and wires is one of these.
  // A new one fails here: write through editNodes / editEdges, or list it with why it is not a
  // person's edit of the graph.
  const PLAIN: [RegExp, string][] = [
    [/^const \[(nodes|edges), set(Nodes|Edges), on(Nodes|Edges)Change\] = use(Nodes|Edges)State/, "where they are made"],
    [/^const edit(Nodes|Edges) = useMemo\(\(\) => whenFree\(\(\) => textAhead\.current, set(Nodes|Edges)\), \[set(Nodes|Edges)\]\);$/, "the locked setters themselves"],
    [/^set(Nodes|Edges): edit(Nodes|Edges),$/, "a composite's new version, handed the locked setters"],
    [/^set(Nodes|Edges),$/, "handed to undo, the tabs and view mode: none is an edit made on a locked graph (undo checks the lock itself)"],
    [/^canvas: \{ beforeView, viewDoc, history, restoring, setNodes, setEdges, setViewport, bump \},$/, "switching between Edit and View runs"],
    [/^const textPane = useTextPane\(\{/, "the code taken is laid over the graph: the other side's write"],
    [/^restoring\.current = true;$|^setNodes\(ns\);$/, "nodes the code placed are laid out: where they stand, not what they say"],
    [/^if \(ids\.length > 0\) setNodes\(\(ns\) => ns\.map\(\(n\) => \(Boolean\(n\.selected\) === want\.has\(n\.id\) \? n : \{ \.\.\.n, selected: want\.has\(n\.id\) \}\)\)\);$/, "what is selected: looking"],
    [/^\}, \[.*\]\);$|^\[.*\],$/, "a list of what a callback depends on"],
  ];
  it("no line of the page writes the nodes or wires with the plain setters, but the listed ones", () => {
    const lines = app.split("\n").map((l) => l.trim()).filter((l) => /\bset(Nodes|Edges)\b/.test(l));
    expect(lines.length).toBeGreaterThan(10);
    for (const line of lines) expect(PLAIN.some(([allowed]) => allowed.test(line)), `not through the lock: ${line}`).toBe(true);
    // The plain setters are handed whole to three places only (undo, the tabs, view mode).
    expect(lines.filter((l) => /^set(Nodes|Edges),$/.test(l))).toHaveLength(6);
  });

  it("each of the page's own edits of the graph goes through the locked setters", () => {
    // Tidy, a node dropped (and its trigger tied), a wire drawn, group, ungroup, a quick fix's
    // tie, a composite's new version.
    expect((app.match(/\beditNodes\(/g) ?? []).length).toBeGreaterThanOrEqual(6);
    expect((app.match(/\beditEdges\(/g) ?? []).length).toBeGreaterThanOrEqual(5);
    expect(app).toContain("setNodes: editNodes,");
    expect(app).toContain("setEdges: editEdges,");
  });

  it("nothing but the page holds the nodes' and wires' state; a part inside the graph can only write through the graph library", () => {
    // A part that writes with useReactFlow (updateNodeData, setNodes, setEdges) is handed to the
    // page as changes, which the page filters. One that kept state of its own would not be.
    const holders = readdirSync(src).filter((f) => /\.tsx?$/.test(f) && !/\.test\./.test(f) && /use(Nodes|Edges)State/.test(read(f)));
    expect(holders).toEqual(["App.tsx"]);
  });
});
