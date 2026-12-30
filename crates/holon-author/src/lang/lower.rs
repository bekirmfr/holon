//! Lowering: the syntax tree of ast.rs onto the flow builder (docs/LANGUAGE.md §5). Every
//! expression becomes nodes from the live catalog and wires between them; a binding is a named
//! wire; a function is a composite frozen with its declared boundary; a route is a `request` node
//! and everything wired to it. The imported names and statements for the outside world are sugar
//! over one leaf each (§5.4).
//!
//! What comes out is a flow document, the same one the canvas saves, so `flow_unit` and
//! `derive_server` apply unchanged and a text's hash is its graph's. Every error carries the span
//! of the expression at fault.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;

use holon_core::{interface_of, CALLS, FAILED, PASSES_EXTRA, TRIGGER, VARIADIC};
use serde_json::json;

use super::ast::*;
use crate::builder::{call_port, FlowBuilder, FlowDocument, Holon, HolonPort, Requirements, Settings};
use crate::canvas::{next_port_name, PlacedBody};
use crate::templates;
use crate::wire::{WParam, WPort, WType};

#[derive(Clone, Debug, PartialEq)]
pub struct LowerError {
    pub span: Span,
    pub message: String,
}

impl fmt::Display for LowerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}: {}", self.span.start.line, self.span.start.col, self.message)
    }
}

type R<T> = Result<T, LowerError>;

fn err<T>(span: Span, message: impl Into<String>) -> R<T> {
    Err(LowerError { span, message: message.into() })
}

/// A text lowered: the flow's name, its document, each top-level node's name in the text by its
/// id (bindings and `node` names), each node's span by its id, and its doing sites.
#[derive(Clone, Debug)]
pub struct Lowered {
    pub name: Option<String>,
    pub doc: FlowDocument,
    pub names: BTreeMap<String, String>,
    pub spans: BTreeMap<String, Span>,
    /// Each doing site of the text, and what reaches it ([`super::reached`]): recorded beside the
    /// document, which doesn't depend on it.
    pub sites: Vec<super::reached::Site>,
    /// Where each `try` block with a catch is written: a step that can fail outside every one, in
    /// a route's own lines, ends the route where it fails (S2), which reached reads too.
    pub tries: Vec<Span>,
}

/// The steps of an action's hold: ts.rs `waited_on` binds `waited_N = when(input, has_value(w))`
/// after its waits, read by nothing (`w` what the wait gave, or past several the list of what each
/// gave); the guard, its `has_value` and the list. The text writes the hold by the order of its
/// statements alone, so it is on no line of the printed text: explain reads what a line gave by
/// the steps feeding nothing else on it, and on the wait's line the hold would stand for what the
/// wait gave. Nor is it what the wait's statement does (the graph's row).
pub(crate) fn wait_holds<'d>(doc: &'d FlowDocument, names: &BTreeMap<String, String>) -> HashSet<&'d str> {
    let into = |id: &str, input: &str| doc.edges.iter().find(|w| w.target == id && w.input() == input).map(|w| w.source.as_str());
    let leaf = |id: &str, name: &str| doc.nodes.iter().any(|n| n.id == id && n.data.body == PlacedBody::Primitive && n.data.name == name);
    let mut holds = HashSet::new();
    for g in doc.nodes.iter().filter(|n| names.get(&n.id).is_some_and(|b| b.starts_with("waited_")) && leaf(&n.id, "guard")) {
        // After a return before the first wait, the hold is itself held to the returns not taken:
        // `when(<the hold>, c)`, with the steps of `c` that feed nothing else.
        let mut g = g.id.as_str();
        if let Some(inner) = into(g, "value").filter(|v| leaf(v, "guard") && into(v, "cond").is_some_and(|d| leaf(d, "has_value")))
            && into(g, "cond").is_some_and(|d| !leaf(d, "has_value"))
        {
            holds.insert(g);
            let mut todo: Vec<&str> = into(g, "cond").into_iter().collect();
            while let Some(id) = todo.pop() {
                let reads: Vec<&str> = doc.edges.iter().filter(|w| w.source == id).map(|w| w.target.as_str()).collect();
                if !holds.contains(id) && !reads.is_empty() && reads.iter().all(|r| holds.contains(r)) {
                    holds.insert(id);
                    todo.extend(doc.edges.iter().filter(|w| w.target == id).map(|w| w.source.as_str()));
                }
            }
            g = inner;
        }
        let Some(test) = into(g, "cond").filter(|d| leaf(d, "has_value")) else { continue };
        holds.extend([g, test]);
        holds.extend(into(test, "value").filter(|l| leaf(l, "list")));
    }
    holds
}

/// The steps of a route's chain past its steps that can fail (S2, `chain_past`): each link,
/// `guard(!has_value(step.failed), reach)`, its `not` and its `has_value`; and the `coalesce`s that
/// hand the respond the first failure. The text writes them by the order of its lines alone, so
/// what a line gave is never one of them: on a step's line a link would stand for what the step
/// gave (explain), and it isn't what the statement does (the graph's row).
pub(crate) fn chain_steps(doc: &FlowDocument) -> HashSet<&str> {
    // The nodes by id, the wires into each node in the wires' order, and how many wires leave each
    // node, gathered once: looked for in every node and wire per question, as they were, a large
    // flow's chain took time that grew with its nodes times its nodes. A node's id is its own
    // (the builder's `next_id`), so the one node of an id is the first and any of them.
    let mut by_id: HashMap<&str, &crate::canvas::Node> = HashMap::new();
    for n in &doc.nodes {
        by_id.entry(n.id.as_str()).or_insert(n);
    }
    let mut wires_into: HashMap<&str, Vec<&crate::canvas::Wire>> = HashMap::new();
    let mut leaving: HashMap<&str, usize> = HashMap::new();
    for w in &doc.edges {
        wires_into.entry(w.target.as_str()).or_default().push(w);
        *leaving.entry(w.source.as_str()).or_default() += 1;
    }
    let into = |id: &str, input: &str| wires_into.get(id).and_then(|ws| ws.iter().copied().find(|w| w.input() == input));
    let node = |id: &str| by_id.get(id).filter(|n| n.data.body == PlacedBody::Primitive).map(|n| n.data.name.as_str());
    // Whether a leaf fails once run, as it is placed (a read's `missing` setting).
    let fails = |id: &str| by_id.get(id).filter(|n| n.data.body == PlacedBody::Primitive).is_some_and(|n| holon_core::fails_with(&n.data.name, crate::wire::frozen_value(&n.data.params, "missing"), true));
    // How many wires leave a node. The `feeds(n) == 1` checks below are defensive: every `not` and
    // `has_value` lowering makes over a failure or a link is made fresh, one wire in and one out
    // (`link`, `tie`, `stmt_tied`), so no text reaches them with a count other than one.
    let feeds = |id: &str| leaving.get(id).copied().unwrap_or(0);
    let composite = |id: &str| by_id.get(id).is_some_and(|n| matches!(n.data.body, PlacedBody::Composite { .. }));
    let failed_out = |w: Option<&crate::canvas::Wire>| w.is_some_and(|w| w.output() == FAILED && (fails(&w.source) || composite(&w.source)));
    let mut steps = HashSet::new();
    for g in doc.nodes.iter().filter(|n| node(&n.id) == Some("guard")) {
        let Some(not) = into(&g.id, "cond").map(|w| w.source.as_str()).filter(|n| node(n) == Some("not") && feeds(n) == 1) else { continue };
        let Some(has) = into(not, "v").map(|w| w.source.as_str()).filter(|n| node(n) == Some("has_value") && feeds(n) == 1) else { continue };
        if failed_out(into(has, "value")) {
            steps.extend([g.id.as_str(), not, has]);
        }
    }
    // A tie held to the chain, `when(has_value(link), v)` (`stmt_tied`).
    let links: HashSet<&str> = steps.iter().copied().filter(|id| node(id) == Some("guard")).collect();
    for g in doc.nodes.iter().filter(|n| node(&n.id) == Some("guard")) {
        if let Some(has) = into(&g.id, "cond").map(|w| w.source.as_str()).filter(|n| node(n) == Some("has_value") && feeds(n) == 1)
            && into(has, "value").is_some_and(|w| links.contains(&w.source.as_str()))
        {
            steps.extend([g.id.as_str(), has]);
        }
    }
    let mut failures: HashSet<&str> = HashSet::new();
    loop {
        let part = |w: Option<&crate::canvas::Wire>, failures: &HashSet<&str>| failed_out(w) || w.is_some_and(|w| failures.contains(w.source.as_str()));
        let found: Vec<&str> = doc.nodes.iter().filter(|n| node(&n.id) == Some("coalesce") && !failures.contains(n.id.as_str()) && part(into(&n.id, "a"), &failures) && part(into(&n.id, "b"), &failures)).map(|n| n.id.as_str()).collect();
        if found.is_empty() {
            break;
        }
        failures.extend(found);
    }
    steps.extend(failures);
    steps
}

/// The source a `js` node's engine compiles: `(inputs) => { body }`, the declared names and the
/// body verbatim, so the body's line 1 is the statement's header line in the file.
pub fn js_source(def: &JsDef) -> String {
    let params: Vec<&str> = def.inputs.iter().map(|p| p.name.text.as_str()).collect();
    js_source_of(&params, &def.body)
}

/// [`js_source`] of its parameters' names and its body.
pub fn js_source_of(params: &[&str], body: &str) -> String {
    format!("({}) => {{{}}}", params.join(", "), body)
}

/// Lower a parsed text.
pub fn lower(file: &File) -> R<Lowered> {
    Lowerer::new(file).run(file).map(|(lowered, _)| lowered)
}

/// [`lower`], saying for each of `watched` the nodes and outputs it was lowered to, wherever it
/// was (none where it never was, or where it is a function's input). The document is the one
/// [`lower`] gives: watching only looks.
pub fn lower_watching(file: &File, watched: &[Expr]) -> R<(Lowered, Found)> {
    let mut lowerer = Lowerer::new(file);
    for (i, e) in watched.iter().enumerate() {
        lowerer.watch.by_span.entry(span_key(e.span)).or_default().push(i);
    }
    lowerer.watch.exprs = watched.to_vec();
    lowerer.watch.found = vec![Vec::new(); watched.len()];
    lowerer.b.holon_traces = Some(BTreeMap::new());
    lowerer.run(file)
}

/// What [`lower_watching`] saw: for each expression watched, the nodes and outputs it was lowered
/// to; and each function's unit, by hash, with the node each of its children is.
#[derive(Clone, Debug, Default)]
pub struct Found {
    pub nodes: Vec<Vec<(String, usize)>>,
    pub holons: BTreeMap<String, Vec<String>>,
    /// Each function's inputs, by its name: what a call of it is given, in order.
    pub inputs: BTreeMap<String, Vec<String>>,
}

fn span_key(s: Span) -> (u32, u32, u32, u32) {
    (s.start.line, s.start.col, s.end.line, s.end.col)
}

/// Whether `at` lies within `outer`.
fn within(at: &Span, outer: &Span) -> bool {
    let (s, e) = ((at.start.line, at.start.col), (at.end.line, at.end.col));
    (outer.start.line, outer.start.col) <= s && e <= (outer.end.line, outer.end.col)
}

/// The expressions a caller of [`lower_watching`] asked for, and what each was lowered to.
#[derive(Default)]
struct Watch {
    by_span: HashMap<(u32, u32, u32, u32), Vec<usize>>,
    exprs: Vec<Expr>,
    found: Vec<Vec<(String, usize)>>,
}

/// The leaf that holds a parameter a function written in place doesn't use (two are held by one
/// `list`): its output goes nowhere, so it never runs, and the printer reads the parameter as
/// unused.
pub(crate) const UNUSED: &str = "is_list";

/// Words the lowering keeps for itself: a TypeScript binding of one is renamed, `name_`.
pub(crate) const RESERVED: &[&str] = &[
    "flow", "port", "every", "browsers", "optional", "collection", "folder", "database", "channel", "holon", "js", "route", "resumes", "respond", "delete", "await", "if", "then", "else",
    "when", "match", "fn", "true", "false", "secret", "state", "now", "random", "random_bytes", "http", "stripe", "json", "parse_json",
];

/// The noun the tree calls another flow's actions by (`import { charge } from "flow:billing-v2"`
/// is `billing_v2.charge(x)` there): its slug with `-` as `_`.
pub(crate) fn call_noun(flow: &str) -> String {
    flow.replace('-', "_")
}

/// A read's (`field`, `lookup`, `get`) setting where the text writes `?.`: `missing` is `nothing`.
/// A plain `.` or `[…]` keeps the catalog's `fail` (stage 3, step 3).
fn missing(optional: bool) -> Vec<(String, String)> {
    if optional { vec![("missing".into(), "nothing".into())] } else { vec![] }
}

/// Plain names for two leaves, read as English.
pub(crate) fn alias(name: &str) -> &str {
    match name {
        "json" => "json_stringify",
        "parse_json" => "json_parse",
        n => n,
    }
}

/// A file handler as the log names it: `on file inbox deleted`.
fn file_label(f: &FileOn) -> String {
    holon_core::FileTrigger { folder: f.folder.clone(), deleted: f.deleted, matching: f.matching.clone().unwrap_or_default() }.label()
}

/// Whether an `http_stream` node pipes its answer to a channel (`updates.pipe(…)`), rather than
/// forwarding it to the route's caller.
fn piped(d: &crate::canvas::NodeData) -> bool {
    crate::wire::frozen_value(&d.params, "pipe").is_some_and(|c| !c.is_empty())
}

/// Inputs a node works without, left unwired (routes.rs `is_optional_input`, core's
/// `has_optional_ports`).
pub(crate) fn is_optional(leaf: &str, input: &str) -> bool {
    input == TRIGGER
        || matches!(
            (leaf, input),
            ("http_request" | "http_stream", "headers" | "body")
                | ("http_upload", "headers")
                | ("flow_call" | "flow_start", "input")
                | ("approval", "shows")
                | ("collection_list" | "file_list", "prefix" | "after")
                | ("file_lines", "from")
                | ("to_number", "radix")
                | ("number_format", "digits")
                | ("slice", "end")
                | ("to_spliced", "count" | "items")
                | ("fill" | "copy_within", "start" | "end")
                | ("index_of" | "includes" | "last_index_of", "from")
                | ("text_contains", "position")
                | ("split", "limit")
                | ("pad", "fill")
                | ("csv_format", "columns")
                | ("date_part" | "date_text" | "date_add", "offset")
                | ("business_day_add" | "business_days_between" | "is_business_day", "holidays")
                | ("xml_text", "path")
        )
}

/// Why a route can't wait: it answers and is done (docs/L4s/typescript-syntax-L4.md §9).
pub(crate) const ROUTE_WAITS: &str = "a route answers and is done, so it doesn't wait: start an action that waits, const started = payment(req.json), and answer with its link, started.waiting.paid";

/// Why a websocket's block can't wait: it runs and is done, as a route does (host-capabilities L4
/// §5.12.14).
pub(crate) const SOCKET_WAITS: &str = "a websocket's block runs and is done, so it doesn't wait: start an action that waits, const started = payment(m.json), and send its link, started.waiting.paid";

/// A declared collection's or folder's leaves, and the names of what they take: `c[k]` reads with
/// `get`, `c[k] = v` writes with `put`, `delete c[k]` with `delete`; `c.list(…)` with `list`.
struct Store {
    /// What it is, as an error says it: "collection", "folder".
    kind: &'static str,
    /// The frozen param that names it.
    param: &'static str,
    get: &'static str,
    put: &'static str,
    delete: &'static str,
    list: &'static str,
    /// Its leaves' inputs: what names an item, and what is written.
    key: &'static str,
    value: &'static str,
}

const COLLECTION: Store = Store {
    kind: "collection",
    param: "collection",
    get: "collection_get",
    put: "collection_put",
    delete: "collection_delete",
    list: "collection_list",
    key: "key",
    value: "value",
};

/// A folder an admin binds on the host (`docs/L4s/named-folders-L4.md`): files by name, as text
/// (`bytes(name)` reads one's bytes).
const FOLDER: Store = Store {
    kind: "folder",
    param: "folder",
    get: "file_read",
    put: "file_write",
    delete: "file_delete",
    list: "file_list",
    key: "name",
    value: "text",
};

/// A number as a param's text: whole numbers without a fraction.
fn number_text(n: f64) -> String {
    if n.is_finite() && n.fract() == 0.0 && n.abs() < 1e15 { format!("{}", n as i64) } else { n.to_string() }
}

/// A value on a wire: a node's output, or, inside a holon or a function, one of its inputs.
#[derive(Clone, Debug)]
enum Val {
    /// A node's output `port`; `explicit` when `.name` picked it out of several, so a further
    /// `.name` is a field and a binding of it names no node.
    Out { id: String, outputs: Vec<WPort>, port: usize, explicit: bool },
    In(String),
}

impl Val {
    /// Whether this is, or carries, an effect the host performs: an Effect output, or a
    /// multi-output node with one.
    fn effectful(&self) -> bool {
        match self {
            Val::Out { outputs, port, .. } => outputs.get(*port).is_some_and(|p| p.ty == WType::Effect) || (outputs.len() > 1 && outputs.iter().any(|p| p.ty == WType::Effect)),
            Val::In(_) => false,
        }
    }
}

/// The decimal leaves whose result is a decimal written as text (host-capabilities L4 §5.1.1):
/// `+` would join it and `<` compare it letter by letter.
const DECIMAL_TEXTS: &[&str] = &["decimal_add", "decimal_sub", "decimal_mul", "decimal_div", "decimal_round", "decimal_sum"];

/// The type a function's port is written with (`amounts: string[]`), as the lowering names it.
fn written_type(t: &TypeExpr) -> WType {
    let arg = |k: usize| t.args.get(k).map_or(WType::Any, written_type);
    match t.name.as_str() {
        "Number" => WType::Number,
        "Boolean" => WType::Boolean,
        "Text" => WType::Text,
        "Record" => WType::Record,
        "Bytes" => WType::Bytes,
        "List" => WType::List(Box::new(arg(0))),
        "Product" => WType::Product(t.args.iter().map(written_type).collect()),
        _ => WType::Any,
    }
}

enum FrameKind {
    /// The flow's own frame: its constants.
    Flow,
    /// A route's block: its request node, and where it responded.
    Route { request: String, responded: Option<Span> },
    /// An `every` block: its tick node, whose `now` is the time of the tick.
    Every { tick: String },
    /// A file handler.
    OnFile,
    /// A mail handler.
    OnMail,
    /// A feed handler.
    OnFeed,
    /// A queue handler.
    OnQueue,
    /// An action's block: its `action` node, and where it responded.
    Action { node: String, responded: Option<Span> },
    /// A websocket's `message` block: its `websocket` node, and where it answered. (Its `open`
    /// is a route's frame, as it answers as a route does.)
    Message { node: String, responded: Option<Span> },
    /// A websocket's `close` block, which answers nobody.
    Close,
    /// A holon's block: its declared outputs, in order, and what each is bound to.
    Holon { declared: Vec<String>, bound: HashMap<String, (Val, Span)>, effects: Vec<(Val, Span)> },
    /// A function's body: the names it uses from around it, in first use, each with its value
    /// there. Each becomes an input of the function after its parameters, which `map` or `fold`
    /// is wired to pass (a capture lifted to an input: the function stays a sealed unit).
    Lambda { captures: Vec<(String, Val)> },
}

struct Frame {
    kind: FrameKind,
    env: HashMap<String, Val>,
    /// A holon's boundary wiring, as `end_holon_exact` takes it: `(port, node, input)`.
    wiring_in: Vec<(String, String, String)>,
    /// `(node, output, port)`.
    wiring_out: Vec<(String, String, String)>,
    /// State keys written in this block, by key: one write per key.
    written: HashMap<String, Span>,
    /// Boundary inputs used more than once, by port: the pass-through node their uses share.
    shared: HashMap<String, Val>,
    /// The nodes placed in this block, in order.
    created: Vec<String>,
    /// How deep in a choice's branches the expression being lowered is (`branch`).
    branches: usize,
    /// The calls placed in a branch: made only when the branch needs them, so left untied.
    in_branches: HashSet<String>,
    /// The reads that never fail placed in a branch of a choice (not a `?.` chain's alone): not
    /// held there (`node`), and read where their line is (`stmt`).
    quiet_in_branches: HashSet<String>,
    /// The functions with a trigger placed in a branch, in order: a call is made when its answer
    /// is needed, but a function that writes hands its writes to its block whatever reads its
    /// answer, so its trigger is what holds it to its branch (`branch_ties`).
    branch_fns: Vec<String>,
    /// For each of those, a value there only when every branch around it is taken: its trigger
    /// is tied to its statement's or its block's only then (`tie`).
    branch_ties: HashMap<String, Val>,
    /// The types its inputs are known to have, by port: a function's, as its ports are written,
    /// and the values a function takes from around it, as they were known there.
    types: HashMap<String, WType>,
    /// In a function's body, `same_value(trigger, trigger)`: true where the call of the function
    /// is reached, nothing where it isn't. Placed once, on the first statement it holds
    /// ([`Lowerer::entered`]).
    entered: Option<Val>,
    /// Each tie held to it ([`Lowerer::entered`]), by the tie it holds: placed once, so two
    /// statements tied alike share it, as one statement's steps do.
    entered_ties: HashMap<(String, usize), Val>,
    /// S2: past the k-th step that can fail outside a `try`, what the lines below it are reached
    /// by, `links[k - 1]`: `guard(!has_value(failed), reach)`, the reach of the lines above it
    /// where the step didn't fail (not reached, it doesn't). Placed when a line below first ties
    /// something to it ([`Lowerer::link`]), so none is left that nothing reads.
    links: Vec<Val>,
    /// How many such steps each node was placed past, for those tied when the block ends
    /// (`tie_block`).
    chained: HashMap<String, usize>,
    /// The calls `a ?? b` falls back to past a left side that can fail outside a `try`, each with
    /// the steps that can fail it is past (`fallback`: the left side's, and the right side's own
    /// to its left), tied past them as the next line's would be (`tie`, `past_steps`). By the
    /// steps, not a count: where they stand on the chain is known once the line is placed (an
    /// `if`'s test, lowered after its body, goes on it first, `stmt`).
    past_failure: HashMap<String, Vec<String>>,
    /// The holds placed, `when(has_value(link), v)` by the link's and `v`'s outputs: one node for
    /// one hold (`held`), as one statement holding two steps places it once, so the same steps
    /// written as two statements (the canvas writes a `try` per step) read as the same flow.
    holds: HashMap<(String, usize, String, usize), Val>,
    /// The steps the last statement's `after` made (an `if`'s test, lowered after its body,
    /// `stmt_tied`): read first, so first on the chain (`stmt`).
    after_made: Vec<String>,
    /// The `failed` outputs of the steps that can fail outside a `try`, in order, each with its
    /// statement's span: the handler's answer is the first that arrived (respond's `failed`).
    uncaught: Vec<Val>,
    uncaught_at: Vec<Span>,
    /// What the block's lines are reached by before any such step: its trigger's value.
    reach: Option<Val>,
    /// The expression being lowered is what a read or a method of a chain reads (`a?.b` in
    /// `a?.b.c`): the next [`Lowerer::expr`] is inside the chain, not its top.
    as_object: bool,
    /// In a chain (from its top, [`Lowerer::expr`]), each `?.` read so far with what it reads and
    /// where its branch starts: what follows it in the chain is reached only where that is there
    /// (`taken_there`). `None` outside a chain.
    shorts: Option<Vec<(usize, Val)>>,
    /// A function written in place: where it is written. A `try` around it catches nothing in it:
    /// what fails in it leaves by its `failed`, which its list method gives on into that `try`
    /// (S2 3), as JavaScript's callback throws through the method.
    written_at: Option<Span>,
    /// Each `finally` being read whose `try` block's steps that can fail were set aside (`stmt`),
    /// innermost last: put back on the chain when its lines end ([`Lowerer::put_back`]).
    aside: Vec<Aside>,
    /// The holds of the values bound by name under an `after` ([`Lowerer::hold`]): one read by
    /// nothing is taken out when the frame ends ([`Lowerer::end_frame`]).
    name_holds: Vec<String>,
}

/// A `try` without a catch, its block's steps that can fail set aside while its `finally` is read
/// (`stmt`): JavaScript runs a `finally` whether its block failed or not, and its lines in order,
/// each where the `finally`'s steps above it didn't fail. So its lines are read on a chain of their
/// own, past the steps above the `try` and the `finally`'s; the block's go back on the chain after
/// them, the `finally`'s after the block's, where the lines below the `try` are past them all.
struct Aside {
    /// The `finally`.
    finally: Span,
    /// How many steps that can fail were on the chain above the `try`.
    above: usize,
    /// The block's steps, their spans and the links placed past them (`Frame::links`).
    failures: Vec<Val>,
    at: Vec<Span>,
    links: Vec<Val>,
    /// How many nodes the frame had placed when the `finally` began (`Frame::created`).
    placed: usize,
}

impl Frame {
    fn new(kind: FrameKind) -> Frame {
        Frame {
            kind,
            env: HashMap::new(),
            wiring_in: vec![],
            wiring_out: vec![],
            written: HashMap::new(),
            shared: HashMap::new(),
            created: vec![],
            branches: 0,
            in_branches: HashSet::new(),
            quiet_in_branches: HashSet::new(),
            branch_fns: vec![],
            branch_ties: HashMap::new(),
            types: HashMap::new(),
            entered: None,
            entered_ties: HashMap::new(),
            links: vec![],
            chained: HashMap::new(),
            past_failure: HashMap::new(),
            holds: HashMap::new(),
            after_made: Vec::new(),
            uncaught: vec![],
            uncaught_at: vec![],
            reach: None,
            as_object: false,
            shorts: None,
            written_at: None,
            aside: Vec::new(),
            name_holds: Vec::new(),
        }
    }
}

/// A handler block's trigger node, the nodes it placed, its header's span, and how a stray's
/// error names the trigger and what to use of it (`the tick`, `now`).
type Block = (String, Vec<String>, Span, (&'static str, String));

struct Lowerer<'a> {
    b: FlowBuilder,
    defs: HashMap<String, &'a HolonDef>,
    /// `js` nodes by name: lowered like holons (`holon`), placed like holons (`place`).
    js_defs: HashMap<String, &'a JsDef>,
    holons: HashMap<String, Holon>,
    in_progress: HashSet<String>,
    collections: HashSet<String>,
    /// The folders the header declares (`folder inbox`): read and written like collections.
    folders: HashSet<String>,
    /// The databases the header declares (`database shop`): `shop.query(…)`, `shop.one(…)`,
    /// `shop.exec(…)`.
    databases: HashSet<String>,
    /// The channels the flow imports (`import updates from "channel:updates"`): sent on, and
    /// subscribed to as a route's answer.
    channels: HashSet<String>,
    /// The mail resources it imports (`import ops from "mail:ops"`): sent through.
    mails: HashSet<String>,
    /// The feeds it imports (`import prices from "feed:prices"`): listened to.
    feeds: HashSet<String>,
    /// The queues it imports (`import payouts from "queue:payouts"`): listened to, sent to.
    queues: HashSet<String>,
    /// The flows whose actions it imports (`import { charge } from "flow:billing"`), by the noun
    /// that calls them (`billing`, or `billing_v2` for `billing-v2`): their slugs.
    calls: HashMap<String, String>,
    /// The flow's own name (`flow("approval")`), and its actions: what `payment(x)` starts.
    flow: Option<String>,
    actions: HashSet<String>,
    /// The secrets the flow imports (`import key from "secret:signing_key"`), optional or not.
    secrets: HashSet<String>,
    /// The flow's state keys (`state.beats`): the only ones a read or write may name.
    state: HashSet<String>,
    /// The streamed call (`http_stream`) the current route's `respond(…, { stream: true })` forwards.
    streamed: Option<String>,
    /// The channel the http call being lowered pipes to (`updates.pipe(api.post(…))`).
    piping: Option<String>,
    /// The file handlers' `on_file` nodes: each a handle, as a `file_handle` is.
    arrivals: HashSet<String>,
    /// Top-level `const`s of literals: lowered afresh in each handler.
    consts: HashMap<String, &'a Expr>,
    frames: Vec<Frame>,
    names: BTreeMap<String, String>,
    spans: BTreeMap<String, Span>,
    lambdas: usize,
    /// How many calls of a function have been placed: whether a statement placed one (`stmt`).
    placed: usize,
    /// What each method being lowered is called on, innermost last: what its call reads as
    /// `ExprKind::Receiver` ([`Lowerer::called`]).
    receivers: Vec<Val>,
    /// How many reads of a part were one of a step's outputs (`req.json`), no step of their own:
    /// whether a statement read one (`stmt_tied`).
    picked: usize,
    /// Each route's request node, the nodes its handler placed, and its head's span: a route is
    /// everything wired to its request, so a node left unwired to it would silently fall out.
    routes: Vec<(String, Vec<String>, Span)>,
    /// Each clock, file and action handler, likewise.
    ticks: Vec<Block>,
    /// Whether the block being lowered is a websocket's: it runs and is done, so it doesn't wait.
    socket: bool,
    /// The first key the flow never keeps (`never_keep: ["cvc"]`), if it has one: it can't wait.
    never_keeps: Option<String>,
    /// The flow's waits by name: an approval's steps, or none for an event. A run keeps one
    /// decision a name, so a name is one wait across the flow (`approval::named_apart`).
    waits: BTreeMap<String, Option<String>>,
    /// What a caller asked to see lowered ([`lower_watching`]): empty but there.
    watch: Watch,
    /// Where each `try` block with a catch is written (ast's `File::tries`): a step that can fail
    /// there is caught, one elsewhere ends its handler (`chain`).
    tries: Vec<Span>,
    /// Each `try` without a catch that has a `finally`, its block's span and its `finally`'s (ast's
    /// `File::finallies`): the `finally`'s lines aren't held to a failure in the block (`stmt`).
    finallies: Vec<(Span, Span)>,
}

impl<'a> Lowerer<'a> {
    fn new(file: &'a File) -> Lowerer<'a> {
        let defs = file.items.iter().filter_map(|i| if let Item::Holon(h) = i { Some((h.name.text.clone(), h)) } else { None }).collect();
        let js_defs = file.items.iter().filter_map(|i| if let Item::Js(j) = i { Some((j.name.text.clone(), j)) } else { None }).collect();
        let collections = file.headers.iter().filter_map(|h| if let HeaderKind::Collection(c) = &h.kind { Some(c.clone()) } else { None }).collect();
        let databases = file.headers.iter().filter_map(|h| if let HeaderKind::Database(d) = &h.kind { Some(d.clone()) } else { None }).collect();
        let channels = file.headers.iter().filter_map(|h| if let HeaderKind::Channel(c) = &h.kind { Some(c.clone()) } else { None }).collect();
        let mails = file.headers.iter().filter_map(|h| if let HeaderKind::Mail(m) = &h.kind { Some(m.clone()) } else { None }).collect();
        let feeds = file.headers.iter().filter_map(|h| if let HeaderKind::Feed(f) = &h.kind { Some(f.clone()) } else { None }).collect();
        let queues = file.headers.iter().filter_map(|h| if let HeaderKind::Queue(q) = &h.kind { Some(q.clone()) } else { None }).collect();
        let calls = file.headers.iter().filter_map(|h| if let HeaderKind::Calls(f) = &h.kind { Some((call_noun(f), f.clone())) } else { None }).collect();
        let secrets = file
            .headers
            .iter()
            .filter_map(|h| match &h.kind {
                HeaderKind::Secret(n) | HeaderKind::Optional(Consent::Secret(n)) => Some(n.clone()),
                _ => None,
            })
            .collect();
        let state = file.headers.iter().filter_map(|h| if let HeaderKind::State(k) = &h.kind { Some(k.clone()) } else { None }).collect();
        let flow = file.headers.iter().find_map(|h| if let HeaderKind::Flow(n) = &h.kind { Some(n.clone()) } else { None });
        let actions = file.items.iter().filter_map(|i| if let Item::Action(a) = i { Some(a.name.text.clone()) } else { None }).collect();
        let folders = file
            .headers
            .iter()
            .filter_map(|h| match &h.kind {
                HeaderKind::Folder(f) => Some(f.clone()),
                _ => None,
            })
            .chain(file.items.iter().filter_map(|i| if let Item::OnFile(o) = i { Some(o.on.folder.clone()) } else { None }))
            .collect();
        Lowerer {
            b: FlowBuilder::new(),
            defs,
            js_defs,
            holons: HashMap::new(),
            in_progress: HashSet::new(),
            collections,
            folders,
            databases,
            channels,
            mails,
            feeds,
            queues,
            calls,
            flow,
            actions,
            secrets,
            state,
            streamed: None,
            piping: None,
            arrivals: HashSet::new(),
            consts: HashMap::new(),
            frames: vec![],
            names: BTreeMap::new(),
            spans: BTreeMap::new(),
            lambdas: 0,
            placed: 0,
            receivers: vec![],
            picked: 0,
            routes: vec![],
            ticks: vec![],
            socket: false,
            never_keeps: file.headers.iter().find_map(|h| if let HeaderKind::NeverKeep(k) = &h.kind { k.first().cloned() } else { None }),
            waits: BTreeMap::new(),
            watch: Watch::default(),
            tries: file.tries.clone(),
            finallies: file.finallies.clone(),
        }
    }

    /// Whether `n` names a holon or a `js` node: either is placed by name, and neither may be
    /// shadowed.
    fn is_def(&self, n: &str) -> bool {
        self.defs.contains_key(n) || self.js_defs.contains_key(n)
    }

    fn frame(&mut self) -> &mut Frame {
        self.frames.last_mut().expect("a frame")
    }

    fn cur(&self) -> &Frame {
        self.frames.last().expect("a frame")
    }

    /// The text lowered, and what each watched expression was lowered to ([`lower_watching`]).
    fn run(mut self, file: &'a File) -> R<(Lowered, Found)> {
        // Holons and js nodes twice defined (or one of each under a name).
        let mut seen = HashSet::new();
        for i in &file.items {
            let name = match i {
                Item::Holon(h) => &h.name,
                Item::Js(j) => &j.name,
                _ => continue,
            };
            if !seen.insert(name.text.as_str()) {
                return err(name.span, format!("there is a function \"{}\" already", name.text));
            }
        }
        let actions: Vec<&ActionDef> = file.items.iter().filter_map(|i| if let Item::Action(a) = i { Some(a) } else { None }).collect();
        for (i, a) in actions.iter().enumerate() {
            if actions[..i].iter().any(|o| o.name.text == a.name.text) {
                return err(a.head, format!("the action {} is written twice: one handler per name", a.name.text));
            }
        }
        let blocks: Vec<&EveryDef> = file.items.iter().filter_map(|i| if let Item::Every(e) = i { Some(e) } else { None }).collect();
        let file_blocks: Vec<&OnFileDef> = file.items.iter().filter_map(|i| if let Item::OnFile(o) = i { Some(o) } else { None }).collect();
        let mail_blocks: Vec<&OnMailDef> = file.items.iter().filter_map(|i| if let Item::OnMail(o) = i { Some(o) } else { None }).collect();
        for (i, b) in mail_blocks.iter().enumerate() {
            if mail_blocks[..i].iter().any(|o| o.mail == b.mail) {
                return err(b.head, format!("{} is written twice: one handler per mail", holon_core::mail_label(&b.mail)));
            }
        }
        let feed_blocks: Vec<&OnFeedDef> = file.items.iter().filter_map(|i| if let Item::OnFeed(o) = i { Some(o) } else { None }).collect();
        for (i, b) in feed_blocks.iter().enumerate() {
            if feed_blocks[..i].iter().any(|o| o.feed == b.feed) {
                return err(b.head, format!("{} is written twice: one handler per feed", holon_core::feed_label(&b.feed)));
            }
        }
        let queue_blocks: Vec<&OnQueueDef> = file.items.iter().filter_map(|i| if let Item::OnQueue(o) = i { Some(o) } else { None }).collect();
        for (i, b) in queue_blocks.iter().enumerate() {
            if queue_blocks[..i].iter().any(|o| o.queue == b.queue) {
                return err(b.head, format!("{} is written twice: one handler per queue", holon_core::queue_label(&b.queue)));
            }
        }
        let sockets: Vec<&WebSocketDef> = file.items.iter().filter_map(|i| if let Item::WebSocket(w) = i { Some(w) } else { None }).collect();
        for (i, w) in sockets.iter().enumerate() {
            if sockets[..i].iter().any(|o| o.path.text == w.path.text) {
                return err(w.path.span, format!("WebSocket {} is written twice: its blocks go in one route.websocket", w.path.text));
            }
        }
        for (i, b) in blocks.iter().enumerate() {
            if blocks[..i].iter().any(|o| o.seconds == b.seconds) {
                return err(b.head, format!("{} is written twice: one handler per period", b.text));
            }
        }
        for (i, b) in file_blocks.iter().enumerate() {
            if let Some(g) = &b.on.matching
                && !holon_core::is_glob(g)
            {
                return err(b.head, format!("{g:?} isn't a pattern of names: `*` and `?` within a folder, `**/` for any folders, `/` between them"));
            }
            if file_blocks[..i].iter().any(|o| o.on == b.on) {
                return err(b.head, format!("{} is written twice: one handler per folder, event and pattern", file_label(&b.on)));
            }
        }
        self.frames.push(Frame::new(FrameKind::Flow));
        // The top level's constants first, each lowered afresh where it is used, then the handlers.
        for i in &file.items {
            if let Item::Stmt(s) = i {
                match &s.kind {
                    StmtKind::Bind { name, value } if literal_param(value).is_some() => {
                        self.check_bindable(name)?;
                        self.consts.insert(name.text.clone(), value);
                    }
                    _ => return err(s.span, "a statement goes in a handler; the top level holds functions and consts of literals"),
                }
            }
        }
        for i in &file.items {
            match i {
                Item::Route(r) => self.route(r)?,
                Item::Every(e) => self.every(e)?,
                Item::OnFile(o) => self.on_file(o)?,
                Item::OnMail(o) => self.on_mail(o)?,
                Item::OnFeed(o) => self.on_feed(o)?,
                Item::OnQueue(o) => self.on_queue(o)?,
                Item::WebSocket(w) => self.websocket(w)?,
                Item::Action(a) => self.action(a)?,
                _ => {}
            }
        }
        // Holons and js nodes nobody placed are still defined (and checked).
        let mut names: Vec<(String, Span)> = self.defs.iter().map(|(n, d)| (n.clone(), d.name.span)).collect();
        names.extend(self.js_defs.iter().map(|(n, d)| (n.clone(), d.name.span)));
        names.sort_by_key(|a| (a.1.start.line, a.1.start.col));
        for (name, span) in names {
            if !self.holons.contains_key(&name) {
                self.holon(&name, span)?;
            }
        }
        let settings = self.settings(file)?;
        let name = file.headers.iter().find_map(|h| if let HeaderKind::Flow(n) = &h.kind { Some(n.clone()) } else { None });
        let holons = self.b.holon_traces.take().unwrap_or_default();
        let mut doc = self.b.finish(settings);
        super::layout::lay_out(&mut doc);
        for node in &mut doc.nodes {
            if let Some(s) = self.spans.get(&node.id) {
                node.extra.insert("source".into(), json!({ "line": s.start.line, "col": s.start.col, "endLine": s.end.line, "endCol": s.end.col }));
            }
        }
        // A route is the connected group holding its request: a statement in its block that
        // doesn't reach the request isn't part of the route, and would be left out of the server.
        let ids: Vec<&str> = doc.nodes.iter().map(|n| n.id.as_str()).collect();
        // Each node's group through an index, and each group as a set: a scan of every group for
        // each handler, and of its group for each node it made, grew with the square of the flow.
        let groups: Vec<HashSet<String>> = crate::routes::components(&ids, &doc.edges).into_iter().map(|g| g.into_iter().collect()).collect();
        let group_at: HashMap<&str, usize> = groups.iter().enumerate().flat_map(|(i, g)| g.iter().map(move |id| (id.as_str(), i))).collect();
        let group_of = |id: &str| group_at.get(id).map(|&i| &groups[i]);
        for (request, created, head) in &self.routes {
            let Some(group) = group_of(request) else { continue };
            if let Some(stray) = created.iter().find(|id| !group.contains(*id)) {
                let span = self.spans.get(stray).copied().unwrap_or(*head);
                return err(span, "this isn't wired to the route's request, so it isn't part of the route (a route is everything wired to its request): use the request in it, or move it to a flow of its own");
            }
        }
        for (tick, created, head, (what, use_)) in &self.ticks {
            let Some(group) = group_of(tick) else { continue };
            if let Some(stray) = created.iter().find(|id| !group.contains(*id)) {
                let span = self.spans.get(stray).copied().unwrap_or(*head);
                return err(span, format!("this isn't wired to {what}, so it isn't part of the handler (a handler is everything wired to its trigger): write something with it, or use {use_} in it"));
            }
        }
        Ok((Lowered { name, doc, names: self.names, spans: self.spans, sites: Vec::new(), tries: self.tries }, Found { nodes: self.watch.found, holons, inputs: BTreeMap::new() }))
    }

    fn settings(&self, file: &File) -> R<Settings> {
        let mut s = Settings::default();
        let mut optional = Vec::new();
        let mut limits = serde_json::Map::new();
        for h in &file.headers {
            match &h.kind {
                // Its defaults where a first deploy reads them (a floor without one starts there);
                // the block, floors and reasons with them, in the server unit.
                HeaderKind::Deployment(d) => {
                    s.port = d.port().map(|p| p.to_string()).unwrap_or_default();
                    s.browsers = d.allowed_origins.as_ref().map(|o| o.default.join(" ")).filter(|b| !b.is_empty());
                    limits.extend(d.starting_limits().into_iter().map(|(n, v)| (n, v.into())));
                    s.deployment = Some((**d).clone());
                }
                HeaderKind::Tags(t) => s.tags = t.clone(),
                HeaderKind::Taint(k) => s.taint = k.clone(),
                HeaderKind::NeverKeep(k) => s.never_keep = k.clone(),
                HeaderKind::Optional(Consent::Secret(n)) => optional.push(format!("SecretRead({n:?})")),
                HeaderKind::Flow(_) | HeaderKind::Secret(_) | HeaderKind::State(_) | HeaderKind::Collection(_) | HeaderKind::Folder(_) | HeaderKind::Database(_) | HeaderKind::Channel(_) | HeaderKind::Mail(_) | HeaderKind::Feed(_) | HeaderKind::Queue(_) => {}
                HeaderKind::Calls(flow) => self.check_calls(flow, h.span, file)?,
            }
        }
        // What the text says of its deployments is kept in its unit, so the server can say where a
        // deployment differs from it (floors.rs `differences`), a plain default as much as a
        // floor, its port's as much as a limit's: a version that changes a default is another unit.
        let mut requirements = Requirements { optional: Some(optional).filter(|o| !o.is_empty()), ..Default::default() };
        if !limits.is_empty() {
            requirements.extra.insert("limits".into(), limits.into());
        }
        if requirements != Requirements::default() {
            s.requirements = Some(requirements);
        }
        Ok(s)
    }

    /// Whether a flow whose actions are imported can be a name: a flow's name (letters, digits, `-` and `_`, as a
    /// deployment's slug is), whose noun is a name of its own, which nothing else in the file has.
    fn check_calls(&self, flow: &str, span: Span, file: &File) -> R<()> {
        let noun = call_noun(flow);
        let name = flow.len() <= 64 && flow.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') && noun.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_');
        if !name {
            return err(span, format!("\"{flow}\" isn't a flow's name: letters, digits, - and _, starting with a letter"));
        }
        let taken = RESERVED.contains(&noun.as_str())
            || interface_of(alias(&noun)).is_some()
            || templates::is_template(&noun)
            || self.is_def(&noun)
            || self.store(&noun).is_some()
            || self.databases.contains(&noun)
            || self.channels.contains(&noun)
            || self.mails.contains(&noun)
            || self.feeds.contains(&noun)
            || self.queues.contains(&noun);
        if taken {
            return err(span, format!("\"{noun}\" is already a name here (a keyword, a leaf, a function or something imported): a flow called by it can't be named so"));
        }
        let twice = file.headers.iter().filter(|h| matches!(&h.kind, HeaderKind::Calls(f) if call_noun(f) == noun)).count();
        if twice > 1 {
            return err(span, format!("`calls` names \"{noun}\" twice"));
        }
        Ok(())
    }

    // ── nodes and wires ──────────────────────────────────────────────────────────────────────

    /// A node from the catalog or the templates, with params, at `span`.
    fn node(&mut self, leaf: &str, params: &[(String, String)], span: Span) -> R<Val> {
        let id = self.b.node(leaf, params, None).or_else(|e| err(span, e))?;
        self.spans.insert(id.clone(), span);
        self.frame().created.push(id.clone());
        // A call in a branch is made where JavaScript evaluates it: where the run reaches its
        // statement and every branch around it is taken, read or not. Its trigger says so, as a
        // function's placed there (`branch_ties`), and its answer is kept as a call's.
        // So is a pure step that can fail (a parse): reached there, handed nothing, it fails. And
        // a read of the host's (S2 step 4): asked where it is reached, it fails where it can't
        // be done.
        // A read that never fails isn't, in any branch: one written with `?.` (`a?.b?.c`'s `?.c`,
        // `taken_there`), or of a value always there (`req.path`): nothing either way, it has
        // nothing to hold. Held, `k.includes("alpha") && req.path !== "/zz"` tied `req.path` to
        // a test of a secret, and a run that only steered by it was withheld.
        let quiet = holon_core::is_part_read(leaf) && params.iter().any(|(k, v)| k == "missing" && v == "nothing");
        let shorts = self.cur().shorts.as_ref().map_or(0, Vec::len);
        if quiet && self.cur().branches > shorts {
            self.frame().quiet_in_branches.insert(id.clone());
        }
        // (One reached as placed, `a === b`, is placed so after it is made: `strict_equals`.)
        if self.cur().branches > 0 && (CALLS.contains(&leaf) || holon_core::reach_tied(leaf)) && !quiet && !holon_core::REACHED_AS_PLACED.contains(&leaf) {
            self.frame().in_branches.insert(id.clone());
            self.frame().branch_fns.push(id.clone());
        }
        Ok(self.out(&id))
    }

    /// `e` where a choice runs it only when it needs it: a branch of `if`, `when` or `match`, or
    /// what `??` falls back to. A call made there is made only then, so it isn't tied to its
    /// block; one made anywhere else in a statement is made when the run reaches the statement.
    fn branch(&mut self, e: &'a Expr) -> R<Val> {
        self.frame().branches += 1;
        let v = self.expr(e);
        self.frame().branches -= 1;
        v
    }

    /// The functions placed in a branch since `since` are entered only where `cond` holds: each
    /// one's tie is there only then, and only where the branches inside this one were taken too.
    fn taken_when(&mut self, since: usize, cond: &Val, span: Span) -> R<()> {
        let placed: Vec<String> = self.cur().branch_fns[since..].to_vec();
        self.taken_where(placed, cond, span)
    }

    /// [`Self::taken_when`] for the steps `placed`.
    fn taken_where(&mut self, placed: Vec<String>, cond: &Val, span: Span) -> R<()> {
        for id in placed {
            let inner = self.cur().branch_ties.get(&id).cloned().unwrap_or_else(|| cond.clone());
            let tie = self.node_with("guard", &[], &[("cond", cond.clone()), ("value", inner)], span)?;
            self.frame().branch_ties.insert(id, tie);
        }
        Ok(())
    }

    /// The same for what `a ?? …` falls back to: taken where `a` has no value. `a === a` is
    /// true of a value and nothing of none, so its `!`, or `true` in its place, says which.
    /// (Where `a` failed it has none either: `fallback` holds the branch past its failure.)
    fn taken_without(&mut self, since: usize, a: &Val, span: Span) -> R<()> {
        if self.cur().branch_fns.len() == since {
            return Ok(());
        }
        let there = self.node_with("equals", &[], &[("a", a.clone()), ("b", a.clone())], span)?;
        let not_there = self.node_with("not", &[], &[("v", there)], span)?;
        let missing = self.node_with("default", &[("value".into(), "true".into()), ("type".into(), "Boolean".into())], &[("value", not_there)], span)?;
        self.taken_when(since, &missing, span)
    }

    /// What follows a `?.` in a chain (`a?.b.c`'s `.c`), placed since `since`, is reached only
    /// where what the `?.` reads (`a`) is there, neither missing nor null: JavaScript's chain
    /// stops at a missing `a`, and the whole of it is undefined (stage 3 step 4). Its branch is
    /// taken where `a === a`, `a` read through `drop_null` as `??` reads it. A read written with
    /// `?.` in it gives nothing either way, and isn't held.
    fn taken_there(&mut self, since: usize, a: &Val, span: Span) -> R<()> {
        let quiet = |me: &Self, id: &String| me.b.data(id).is_some_and(|d| holon_core::is_part_read(&d.name) && crate::wire::frozen_value(&d.params, "missing") == Some("nothing"));
        let placed: Vec<String> = self.cur().branch_fns[since..].iter().filter(|id| !quiet(self, id)).cloned().collect();
        if placed.is_empty() {
            return Ok(());
        }
        let a = match a {
            Val::Out { outputs, port, .. } if outputs.get(*port).is_some_and(|p| p.ty.never_null()) => a.clone(),
            _ => self.node_with("drop_null", &[], &[("value", a.clone())], span)?,
        };
        let there = self.node_with("equals", &[], &[("a", a.clone()), ("b", a)], span)?;
        self.taken_where(placed, &there, span)
    }

    /// A `?.` read (`a?.b`) placed in a chain: what follows it there is placed in a branch taken
    /// where `a` is there (`taken_there`, when the chain's top is lowered).
    fn short(&mut self, a: Val) {
        let since = self.cur().branch_fns.len();
        let f = self.frame();
        if let Some(opened) = f.shorts.as_mut() {
            opened.push((since, a));
            f.branches += 1;
        }
    }

    /// Tie node `id`'s trigger to `v`: for a function placed in a branch, only where the branch
    /// is taken (`branch_ties`), that tie on the call's own place in the text.
    fn tie(&mut self, v: &Val, id: &str, span: Span) -> R<()> {
        self.tie_as(v, id, span, false)
    }

    /// [`Self::tie`], the tie held to the function being entered (`entered`) outermost where
    /// `entered` says, over the hold to the chain, as a line's reach is (`stmt_tied`): a step past
    /// its line's own steps that can fail is then held as the line's other steps are, so a
    /// function's `xs.map(f)` past its `order.lines` reads back as written (stage 3 step 4).
    fn tie_as(&mut self, v: &Val, id: &str, span: Span, entered: bool) -> R<()> {
        let v = match self.cur().branch_ties.get(id).cloned() {
            // Past a step that can fail, the line's reach is a link of the chain (`link`): the
            // branch is tied where it is taken over the block's own reach, held to the chain,
            // outermost, `when(has_value(link), guard(taken, reach))`, as a line below the step
            // that makes the call in an `if` is: so either text reads as the same steps (S2 3).
            Some(taken) if matches!(v, Val::Out { id: l, .. } if self.cur().links.iter().any(|k| matches!(k, Val::Out { id, .. } if id == l))) && self.cur().reach.is_some() => {
                let at = self.spans.get(id).copied().unwrap_or(span);
                let reach = self.cur().reach.clone().expect("checked");
                let Val::Out { id: l, .. } = v else { unreachable!("matched above") };
                let depth = self.cur().links.iter().position(|k| matches!(k, Val::Out { id, .. } if id == l)).map_or(0, |i| i + 1);
                let arm = self.node_with("guard", &[], &[("cond", taken.clone()), ("value", reach)], at)?;
                // Not where the branch's test is nothing already wherever the chain would hold
                // it, as `stmt_tied` doesn't hold a line's `after` then (`needs_the_last_step`):
                // `c(notes[k]) ? f() : undefined`, the test made of the read, reads back as
                // `if (guard !== undefined) f()`, which that rule leaves unheld.
                if self.needs_the_last_step(&taken, depth) {
                    let arm = if entered { self.entered(arm, span)? } else { arm };
                    return self.connect(&arm, id, TRIGGER, span);
                }
                let has = self.node_with("has_value", &[], &[("value", v.clone())], at)?;
                self.node_with("guard", &[], &[("cond", has), ("value", arm)], at)?
            }
            Some(taken) => {
                let at = self.spans.get(id).copied().unwrap_or(span);
                self.node_with("guard", &[], &[("cond", taken), ("value", v.clone())], at)?
            }
            None => v.clone(),
        };
        // What `??` falls back to past a step that can fail (`fallback`): where its branch is
        // taken, held to the chain past that step, outermost, as a line below it is,
        // `when(has_value(chain), taken)`, so it reads back as the same steps.
        let past = self.cur().past_failure.get(id).cloned();
        // Not where `v` is nothing already wherever the chain would hold it (as `stmt_tied`
        // leaves an `after` then, `needs_the_last_step`): `c ? ping(…) : undefined` with `c`
        // made of a read on the line reads back as a line of its own below the read.
        let link = match past {
            Some(steps) => {
                let depth = self.past_steps(&steps, span)?;
                let depth = if self.needs_the_last_step(&v, depth) { 0 } else { depth };
                self.link(depth)?
            }
            None => None,
        };
        let v = match link {
            Some(c) => {
                // On the step's line: tied at the block's end, `span` is the block's, which
                // the graph reads as its trigger's row.
                let at = self.spans.get(id).copied().unwrap_or(span);
                self.held(c, v, at)?
            }
            None => v,
        };
        let v = if entered { self.entered(v, span)? } else { v };
        self.connect(&v, id, TRIGGER, span)
    }

    /// `v` held to the chain past `link`, `when(has_value(link), v)`: placed once for the pair, so
    /// two statements held alike share it as one statement's steps do.
    fn held(&mut self, link: Val, v: Val, at: Span) -> R<Val> {
        let key = match (&link, &v) {
            (Val::Out { id: a, port: pa, .. }, Val::Out { id: b, port: pb, .. }) => Some((a.clone(), *pa, b.clone(), *pb)),
            _ => None,
        };
        if let Some(h) = key.as_ref().and_then(|k| self.cur().holds.get(k)) {
            return Ok(h.clone());
        }
        let has = self.node_with("has_value", &[], &[("value", link)], at)?;
        let hold = self.node_with("guard", &[], &[("cond", has), ("value", v)], at)?;
        if let Some(k) = key {
            self.frame().holds.insert(k, hold.clone());
        }
        Ok(hold)
    }

    /// How many steps on the chain a step past `steps` is past: through the last of them. One not
    /// on the chain yet goes on it now, in their order.
    fn past_steps(&mut self, steps: &[String], span: Span) -> R<usize> {
        let on = |me: &Self, s: &String| me.cur().uncaught.iter().position(|f| matches!(f, Val::Out { id, .. } if id == s));
        let missing: Vec<String> = steps.iter().filter(|s| on(self, s).is_none()).cloned().collect();
        if !missing.is_empty() {
            self.chain_past(&missing, span)?;
        }
        Ok(steps.iter().filter_map(|s| on(self, s)).map(|i| i + 1).max().unwrap_or(0))
    }

    fn out(&self, id: &str) -> Val {
        let outputs = self.b.data(id).map(|d| d.outputs.clone()).unwrap_or_default();
        Val::Out { id: id.into(), outputs, port: 0, explicit: false }
    }

    /// `v` read whole. A function placed with several value outputs (one returning `{ a, b }`,
    /// which lowers to one output per key) is the record of them, as JavaScript reads what such a
    /// function gives; its effects and its calls' answers stay outputs of their own. One output,
    /// one picked by `.name`, or a template's first (a route's request) is itself.
    fn whole(&mut self, v: Val, span: Span) -> R<Val> {
        let Val::Out { id, outputs, explicit: false, .. } = &v else { return Ok(v) };
        let Some(PlacedBody::Composite { hash }) = self.b.data(id).map(|d| &d.body) else { return Ok(v) };
        let calls = self.b.call_outputs_of(hash);
        // Not its failure (`failed`, 2b): what a step gives where it failed is no value.
        let values: Vec<usize> = (0..outputs.len()).filter(|&k| outputs[k].ty != WType::Effect && !calls.contains(&outputs[k].name) && outputs[k].name != FAILED).collect();
        if values.len() < 2 {
            return Ok(v);
        }
        let (id, outputs) = (id.clone(), outputs.clone());
        let mut acc = self.node("record", &[], span)?;
        for k in values {
            let value = Val::Out { id: id.clone(), outputs: outputs.clone(), port: k, explicit: true };
            acc = self.node_with("with_field", &[("name".into(), outputs[k].name.clone())], &[("record", acc), ("value", value)], span)?;
        }
        Ok(acc)
    }

    /// Wire `v` into `to`'s `input`; a holon's or function's input is recorded for its boundary.
    ///
    /// A boundary input feeds exactly one inner port (core promotes one edge per input), so an
    /// input used twice passes through one node the uses share: `guard(true, input)`, the
    /// identity on presence. It is placed on the second use, and the first use is moved onto it.
    fn connect(&mut self, v: &Val, to: &str, input: &str, span: Span) -> R<()> {
        if let Val::Out { explicit: false, outputs, .. } = v
            && outputs.len() > 1
        {
            let whole = self.whole(v.clone(), span)?;
            if !matches!((&whole, v), (Val::Out { id: a, .. }, Val::Out { id: b, .. }) if a == b) {
                return self.connect(&whole, to, input, span);
            }
        }
        match v {
            Val::Out { id, outputs, port, .. } => {
                let output = outputs.get(*port).map(|p| p.name.clone()).unwrap_or_else(|| "out".into());
                self.b.wire(id, &output, to, input).or_else(|e| err(span, e))
            }
            Val::In(port) => {
                if let Some(shared) = self.cur().shared.get(port).cloned() {
                    return self.connect(&shared, to, input, span);
                }
                let first = self.cur().wiring_in.iter().position(|(p, _, _)| p == port);
                let Some(k) = first else {
                    self.frame().wiring_in.push((port.clone(), to.into(), input.into()));
                    return Ok(());
                };
                let always = self.node("const", &[("value".into(), "true".into()), ("type".into(), "Boolean".into())], span)?;
                let pass = self.node_with("guard", &[], &[("cond", always)], span)?;
                let Val::Out { id: pass_id, .. } = &pass else { unreachable!() };
                let pass_id = pass_id.clone();
                let (_, first_node, first_input) = std::mem::replace(&mut self.frame().wiring_in[k], (port.clone(), pass_id.clone(), "value".into()));
                self.b.wire(&pass_id, "out", &first_node, &first_input).or_else(|e| err(span, e))?;
                self.b.wire(&pass_id, "out", to, input).or_else(|e| err(span, e))?;
                self.frame().shared.insert(port.clone(), pass);
                Ok(())
            }
        }
    }

    /// A node with its inputs wired from values, in port order, growing a variadic leaf as needed.
    fn node_with(&mut self, leaf: &str, params: &[(String, String)], inputs: &[(&str, Val)], span: Span) -> R<Val> {
        let v = self.node(leaf, params, span)?;
        let Val::Out { id, .. } = &v else { unreachable!() };
        let id = id.clone();
        if inputs.len() > 2 && VARIADIC.contains(&leaf) {
            // A reach kept last (a calculation's, stage 3 step 6) is one of the inputs it grows to.
            let reach = self.b.data(&id).is_some_and(|d| d.inputs.last().is_some_and(|p| p.name == TRIGGER));
            self.b.arity(&id, inputs.len() + usize::from(reach)).or_else(|e| err(span, e))?;
        }
        for (port, val) in inputs {
            self.connect(val, &id, port, span)?;
        }
        Ok(self.out(&id))
    }

    /// `a === b` (stage 3 step 5, core's `COMPARISONS`): a `strict_equals`, reached where its line
    /// is, which fails where neither side arrived: placed with its reach and its failure (core's
    /// `REACHED_AS_PLACED`), and tied as a read is, in a branch where it is taken. With a side a
    /// `const` (`x === "admin"`, a `switch`'s case) it can't fail, that side always there: placed
    /// as the catalog has it, computed where it is read, as before stage 3 (and as
    /// `strict_equals(a, b)` written as its leaf is, print.rs `written_as_eq`).
    fn strict_equals(&mut self, a: Val, b: Val, span: Span) -> R<Val> {
        let constant = |me: &Self, v: &Val| matches!(v, Val::Out { id, .. } if me.b.data(id).is_some_and(|d| d.name == "const"));
        let can_fail = !constant(self, &a) && !constant(self, &b);
        let eq = self.node_with("strict_equals", &[], &[("a", a), ("b", b)], span)?;
        if can_fail && let Val::Out { id, .. } = &eq {
            let id = id.clone();
            self.b.reached_as_placed(&id).or_else(|e| err(span, e))?;
            if self.cur().branches > 0 {
                self.frame().in_branches.insert(id.clone());
                self.frame().branch_fns.push(id.clone());
            }
            return Ok(self.out(&id));
        }
        Ok(eq)
    }

    /// `base.method(…)` (`base?.method(…)` where `optional`), `call` what the method is (stage 3
    /// step 8): JavaScript reads `base.method` first, which throws where `base` is missing or
    /// null. A `called_on` step reads it so, named by the method, and gives `base` on, of its type,
    /// which the method's leaf is picked by; set to give nothing where the text writes `?.`, what
    /// follows it in the chain, the call's arguments too, is then reached only where `base` is
    /// there ([`Self::short`]). A value always there ([`Self::always_there`]) needs none.
    /// `x.length` of a step with an output named so is that output, as `.name` picks one.
    fn called(&mut self, base: &'a Expr, method: &Name, optional: bool, built: bool, call: &'a Expr) -> R<Val> {
        self.frame().as_object = true;
        let v = self.expr(base)?;
        if let Val::Out { id, outputs, explicit: false, .. } = &v
            && matches!(call.kind, ExprKind::TextOrList { .. })
            && outputs.len() > 1
            && let Some(k) = outputs.iter().position(|p| p.name == method.text)
        {
            self.picked += 1;
            return Ok(Val::Out { id: id.clone(), outputs: outputs.clone(), port: k, explicit: true });
        }
        // A list written in place (`[...xs].m()`) is made before its method is read.
        let there = built || self.always_there(&v);
        let it = if there {
            v.clone()
        } else {
            let mut params = vec![("name".to_string(), method.text.clone())];
            params.extend(missing(optional));
            let mut read = self.node_with("called_on", &params, &[("value", v.clone())], base.span.to(method.span))?;
            if let (Val::Out { outputs, port, .. }, Some(ty)) = (&mut read, self.typed(&v).cloned())
                && let Some(p) = outputs.get_mut(*port)
            {
                p.ty = ty;
            }
            read
        };
        if optional && !there {
            self.short(v);
        }
        self.receivers.push(it);
        self.frame().as_object = true;
        let made = self.expr(call);
        self.receivers.pop();
        made
    }

    /// Whether `v` is always there where it is read: a record a handler is given, or a record or
    /// a list the text builds (`templates::always_there`): a read of a part of it can't fail.
    fn always_there(&self, v: &Val) -> bool {
        let Val::Out { id, port, outputs, .. } = v else { return false };
        let Some(d) = self.b.data(id) else { return false };
        outputs.get(*port).is_some_and(|p| crate::templates::always_there(&d.body, &d.name, &p.name))
    }

    /// `base[key]`, by what each is known to be. A number picks a list's item (`get`, as
    /// JavaScript's: nothing past its end or for a negative one), on a list or on a value of no
    /// known type; on a record it names the field as JavaScript does (`r[0]` is `r["0"]`); a
    /// text's character is refused, naming the two forms it could be. Any other key reads a
    /// record's field (`lookup`). `optional` where the text writes `base?.[key]`.
    fn index(&mut self, base: Val, key: Val, key_span: Span, span: Span, optional: bool) -> R<Val> {
        let missing = missing(optional || self.always_there(&base));
        if self.typed(&key) != Some(&WType::Number) {
            return self.node_with("lookup", &missing, &[("record", base), ("key", key)], span);
        }
        match self.typed(&base) {
            Some(WType::Record) => {
                let name = self.node_with("as_text", &[], &[("value", key)], key_span)?;
                self.node_with("lookup", &missing, &[("record", base), ("key", name)], span)
            }
            Some(WType::Text) => err(span, "a text's character is s.at(i), from the end when i is negative, or s.charAt(i), \"\" past its end: s[i] is neither"),
            _ => self.node_with("get", &missing, &[("list", base), ("index", key)], span),
        }
    }

    /// A collection's key or a folder's file name in `c[k]`: a number is its text, as
    /// JavaScript's property key is (`beats[3]` is `beats["3"]`, `beats[n + 1]` too).
    fn key_text(&mut self, k: Val, span: Span) -> R<Val> {
        let number = self.typed(&k) == Some(&WType::Number) || matches!(&k, Val::Out { id, outputs, port, .. } if outputs.get(*port).is_some_and(|p| self.numeric(id, &p.name)));
        if number {
            return self.node_with("as_text", &[], &[("value", k)], span);
        }
        Ok(k)
    }

    /// Whether node `id`'s `output` is known to be a number: its type says so, or it is `+` of
    /// numbers (an `add` gives any value, as a text on either side joins). Each sum below asked
    /// once, without recursing: `a1 = a0 + a0`, `a2 = a1 + a1`… asked again at each use was
    /// 2^k asks (twenty-two such lines took half a second to compile, audit R17), and a chain of
    /// sums as long as a text may be is as deep.
    fn numeric(&self, id: &str, output: &str) -> bool {
        let mut known: HashMap<(&str, &str), bool> = HashMap::new();
        let mut entered: HashSet<(&str, &str)> = HashSet::new();
        // Each port, and whether its sources are asked already: it is known once they are.
        let mut asking = vec![((id, output), false)];
        while let Some((port, sources_asked)) = asking.pop() {
            #[cfg(test)]
            asks::count();
            if known.contains_key(&port) {
                continue;
            }
            let (id, output) = port;
            let Some(d) = self.b.data(id) else {
                known.insert(port, false);
                continue;
            };
            if d.outputs.iter().any(|p| p.name == output && p.ty == WType::Number) {
                known.insert(port, true);
                continue;
            }
            // (Its sides: not its reach, a calculation's since stage 3 step 6.)
            let sources: Option<Vec<(&str, &str)>> = (d.name == "add").then(|| d.inputs.iter().filter(|p| p.name != TRIGGER).map(|p| self.b.source(id, &p.name)).collect()).flatten();
            let Some(sources) = sources else {
                known.insert(port, false);
                continue;
            };
            if sources_asked {
                // A source still unknown is on a cycle back to this sum: not known to be a number.
                known.insert(port, sources.iter().all(|s| known.get(s) == Some(&true)));
            } else if entered.insert(port) {
                asking.push((port, true));
                asking.extend(sources.into_iter().filter(|s| !known.contains_key(s)).map(|s| (s, false)));
            }
        }
        known.get(&(id, output)) == Some(&true)
    }

    /// The type `v` is known to have: its node's output's, or an input's as the frame knows it.
    fn typed<'v>(&'v self, v: &'v Val) -> Option<&'v WType> {
        match v {
            Val::Out { outputs, port, .. } => outputs.get(*port).map(|p| &p.ty),
            Val::In(port) => self.cur().types.get(port),
        }
    }

    /// The decimal leaf that made `v`, if one did (`DECIMAL_TEXTS`).
    fn decimal_leaf(&self, v: &Val) -> Option<String> {
        let Val::Out { id, .. } = v else { return None };
        let name = &self.b.data(id)?.name;
        DECIMAL_TEXTS.contains(&name.as_str()).then(|| name.clone())
    }

    /// The input names of a variadic leaf grown to `n`.
    fn variadic_ports(first: &[WPort], n: usize) -> Vec<String> {
        let mut names: Vec<String> = first.iter().map(|p| p.name.clone()).collect();
        while names.len() < n {
            let existing: Vec<&str> = names.iter().map(String::as_str).collect();
            names.push(next_port_name(&existing));
        }
        names
    }

    // ── statements ───────────────────────────────────────────────────────────────────────────

    fn check_bindable(&self, name: &Name) -> R<()> {
        let n = name.text.as_str();
        if interface_of(n).is_some() || templates::is_template(n) {
            return err(name.span, format!("\"{n}\" is a leaf; a binding may not shadow it"));
        }
        if RESERVED.contains(&n) {
            return err(name.span, format!("\"{n}\" is a keyword; a binding may not shadow it"));
        }
        if let Some(s) = self.store(n) {
            return err(name.span, format!("\"{n}\" is a {}; a binding may not shadow it", s.kind));
        }
        if self.databases.contains(n) {
            return err(name.span, format!("\"{n}\" is a database; a binding may not shadow it"));
        }
        if self.channels.contains(n) {
            return err(name.span, format!("\"{n}\" is a channel; a binding may not shadow it"));
        }
        if self.mails.contains(n) {
            return err(name.span, format!("\"{n}\" is a mail; a binding may not shadow it"));
        }
        if self.feeds.contains(n) {
            return err(name.span, format!("\"{n}\" is a feed; a binding may not shadow it"));
        }
        if self.queues.contains(n) {
            return err(name.span, format!("\"{n}\" is a queue; a binding may not shadow it"));
        }
        if self.calls.contains_key(n) {
            return err(name.span, format!("\"{n}\" is a flow; a binding may not shadow it"));
        }
        if self.is_def(n) {
            return err(name.span, format!("\"{n}\" is a function; a binding may not shadow it"));
        }
        if self.cur().env.contains_key(n) {
            return err(name.span, format!("there is a \"{n}\" already"));
        }
        Ok(())
    }

    /// A statement, its sinks tied to what `after` names when it has one; the rest are tied to the
    /// block's trigger when the block ends (`route`, `holon`).
    ///
    /// S2: past a step that can fail outside a `try`, a line is reached only where that step
    /// didn't fail, as JavaScript's lines below a throw aren't run: what ties it is the block's
    /// chain (`chain`), the lines above's reach held to no failure.
    fn stmt(&mut self, s: &'a Stmt) -> R<()> {
        // Past a `finally` whose block's steps were set aside: they go back on the chain, and the
        // `finally`'s after them (`put_back`).
        while self.cur().aside.last().is_some_and(|a| !within(&s.span, &a.finally)) {
            self.put_back()?;
        }
        // The first line of a `finally` of a `try` without a catch: the block's steps that can
        // fail are set aside (`Aside`), so its lines are past the steps above the `try` alone, as
        // JavaScript runs a `finally` whether its block failed or not (2b), and past the
        // `finally`'s own above them, as it runs them in order. Below it the block's failure goes
        // on: the lines there are past it again, and past the `finally`'s. (Before stage 3 step
        // 4f each line of a `finally` was past the steps above the `try` alone, the steps of its
        // own line and of the lines above it in the `finally` too: a `finally` that could fail
        // read as another flow than JavaScript runs, and was refused as written back.)
        let starts: Vec<(Span, Span)> = self.finallies.iter().filter(|(_, f)| within(&s.span, f) && !self.cur().aside.iter().any(|a| a.finally == *f)).copied().collect();
        for (block, finally) in starts {
            let Some(above) = self.cur().uncaught_at.iter().position(|a| within(a, &block)) else { continue };
            let placed = self.cur().created.len();
            let f = self.frame();
            let failures = f.uncaught.split_off(above);
            let at = f.uncaught_at.split_off(above);
            let links = f.links.split_off(above.min(f.links.len()));
            f.aside.push(Aside { finally, above, failures, at, links, placed });
        }
        let depth = self.cur().uncaught.len();
        let before = self.cur().created.len();
        // The chain as it stood above the line: `stmt_tied` may put what an `after` read on it.
        let known = self.cur().uncaught.len();
        self.frame().after_made.clear();
        self.stmt_tied(s, depth)?;
        // What its `after` made (an `if`'s test, lowered after the line's own steps) is read
        // before them: a read in the test (S2 4) is on the chain before a request in the body,
        // or the read would be tied past the request that its test holds (a loop).
        let first = std::mem::take(&mut self.frame().after_made);
        let mut placed: Vec<String> = first.iter().filter(|id| self.cur().created[before..].contains(id)).cloned().collect();
        placed.extend(self.cur().created[before..].iter().filter(|id| !first.contains(id)).cloned());
        // JavaScript reads a line left to right and stops at the part that fails: what the line
        // does after a step of its own that can fail (a call it makes, a write of what it
        // computed) is past that step too, as the next line's is. The steps are placed in the
        // order the line reads them, so each is past those placed before it.
        // A read that never fails placed in a choice's branch (`c ? { seq: e.id } : undefined`)
        // isn't held there (`node`), so it is read where its line is, not past the branch's own
        // steps that can fail to its left, which the branch holds: the text written back reads it
        // on a line of its own above them.
        let mut own = 0;
        for id in &placed {
            let at = if self.cur().quiet_in_branches.contains(id) { depth } else { depth + own };
            if at > 0 {
                self.frame().chained.entry(id.clone()).or_insert(at);
            }
            if self.uncaught_step(id) && !self.cur().uncaught[..known].iter().any(|f| matches!(f, Val::Out { id: i, .. } if i == id)) {
                own += 1;
            }
        }
        self.chain_past(&placed, s.span)
    }

    /// The chain past the first `depth` steps that can fail outside a `try` (`Frame::links`),
    /// placed up to there if it isn't yet; none for none.
    fn link(&mut self, depth: usize) -> R<Option<Val>> {
        if depth == 0 {
            return Ok(None);
        }
        while self.cur().links.len() < depth {
            let k = self.cur().links.len();
            let reach = self.cur().links.last().cloned().or_else(|| self.cur().reach.clone()).expect("a block with a reach");
            let (failed, span) = (self.cur().uncaught[k].clone(), self.cur().uncaught_at[k]);
            let has = self.node_with("has_value", &[], &[("value", failed)], span)?;
            let not = self.node_with("not", &[], &[("v", has)], span)?;
            let link = self.node_with("guard", &[], &[("cond", not), ("value", reach)], span)?;
            self.frame().links.push(link);
        }
        Ok(self.cur().links.get(depth - 1).cloned())
    }

    /// Whether step `id`, as placed, can fail once reached: a pure step, or a call one of whose
    /// answers is a failure (2f: another flow's action, awaited), by core's `fails_with` (a `===`
    /// only where placed with its failure, [`Self::strict_equals`]); or a call of a function of
    /// the flow's with a failure of its own (2b).
    fn can_fail_placed(&self, id: &str) -> bool {
        self.b.data(id).is_some_and(|d| match &d.body {
            crate::canvas::PlacedBody::Primitive => holon_core::fails_with(&d.name, crate::wire::frozen_value(&d.params, "missing"), d.outputs.iter().any(|o| o.name == FAILED)),
            crate::canvas::PlacedBody::Composite { .. } => d.outputs.iter().any(|o| o.name == FAILED),
            _ => false,
        })
    }

    /// Whether `id` is a step that can fail placed outside every `try` with a catch: its failure
    /// is the handler's (S2). Only in a block whose lines have a reach of their own (`reach`).
    fn uncaught_step(&self, id: &str) -> bool {
        self.cur().reach.is_some()
            && self.can_fail_placed(id)
            && self.spans.get(id).is_some_and(|at| !self.tries.iter().any(|t| within(at, t) && !self.cur().written_at.is_some_and(|w| within(&w, t))))
    }

    /// What `catch (e)` binds (ts.rs `caught`, S2 2e): the failure of the `try` block written at
    /// `tried`, the first that arrived of its steps that can fail (only one can: the lines below
    /// one that failed aren't reached), `coalesce(a = f, b = the rest)`; a `try` inside it with a
    /// catch of its own catches its own. Where it has none, nothing: `guard(false, false)`.
    fn caught(&mut self, tried: Span, at: Span) -> R<Val> {
        let inner: Vec<Span> = self.tries.iter().filter(|t| **t != tried && within(t, &tried)).copied().collect();
        let steps: Vec<String> = self
            .cur()
            .created
            .iter()
            .filter(|id| {
                self.can_fail_placed(id) && self.spans.get(*id).is_some_and(|s| within(s, &tried) && !inner.iter().any(|t| within(s, t)))
            })
            .cloned()
            .collect();
        if steps.is_empty() {
            let no = self.node("const", &[("value".into(), "false".into()), ("type".into(), "Boolean".into())], at)?;
            return self.node_with("guard", &[], &[("cond", no.clone()), ("value", no)], at);
        }
        let failed: Vec<Val> = steps.iter().map(|id| self.failed_of(id)).collect();
        self.first_failed(&failed, at)
    }

    /// The first of `failed` that has a value: a `coalesce` of the first half's and the second
    /// half's, each the same down to one. Split in the middle, not one `coalesce` inside the next,
    /// because written back each is a call in the one above it: a try of 60 lines that can fail
    /// is then 6 calls deep, not 59, under the reader's bound on nested calls (stage 3 step 4c,
    /// which gives every try this value). Up to three it is the chain: `coalesce(a, coalesce(b, c))`.
    fn first_failed(&mut self, failed: &[Val], at: Span) -> R<Val> {
        if let [one] = failed {
            return Ok(one.clone());
        }
        let (first, rest) = failed.split_at(failed.len() / 2);
        let a = self.first_failed(first, at)?;
        let b = self.first_failed(rest, at)?;
        self.node_with("coalesce", &[], &[("a", a), ("b", b)], at)
    }

    /// The `failed` output of node `id`.
    fn failed_of(&self, id: &str) -> Val {
        let outputs = self.b.data(id).map(|d| d.outputs.clone()).unwrap_or_default();
        let port = outputs.iter().position(|p| p.name == FAILED).unwrap_or(0);
        Val::Out { id: id.into(), outputs, port, explicit: true }
    }

    /// After a statement that placed steps that can fail outside a `try`: the lines below are
    /// reached where none of them failed, `guard(!has_value(failed), reach)` for each in turn (a
    /// step not reached gives no failure, so the lines below go on; [`Self::link`]), and each
    /// failure is one the handler answers with (`uncaught`).
    fn chain_past(&mut self, placed: &[String], at: Span) -> R<()> {
        for id in placed {
            if !self.uncaught_step(id) || self.cur().uncaught.iter().any(|f| matches!(f, Val::Out { id: i, .. } if i == id)) {
                continue;
            }
            let failed = self.failed_of(id);
            // On the statement, not the step: a cursor on the step picks the step alone.
            self.frame().uncaught.push(failed);
            self.frame().uncaught_at.push(at);
            // An HTTP route places its link at once, whether a line below ties to it or not: it
            // answers whether the step failed, so that is computed in the run where the secret
            // decides it, and the run's record is withheld for it (2a's rule, the row "past" of
            // `a_runs_record_reads_the_same_whatever_its_secret`). Left lazy, the answer's 500 or
            // 200 alone would say it, under a record that is merely marked.
            // (A `finally`'s, when its block's are put back, `put_back`: the chain its lines are
            // read on is theirs alone, and the lines below the `try` are past the block's too.)
            if self.http() && self.cur().aside.is_empty() {
                let depth = self.cur().uncaught.len();
                self.link(depth)?;
            }
        }
        Ok(())
    }

    /// Whether the frame is an HTTP route's, which places its links at once (`chain_past`).
    fn http(&self) -> bool {
        matches!(&self.cur().kind, FrameKind::Route { request, .. } if self.b.data(request).is_some_and(|d| d.name == "request"))
    }

    /// The innermost `finally` being read ends (`Aside`): its `try` block's steps that can fail go
    /// back on the chain, and the `finally`'s after them, so the lines below the `try` are past
    /// them all. What the `finally`'s lines placed past its own steps is tied first, as the
    /// block's end would tie it (`tie_block`), to the chain they were read on: the `finally`'s
    /// steps stand past the block's on the chain from here.
    fn put_back(&mut self) -> R<()> {
        let Some(a) = self.frame().aside.pop() else { return Ok(()) };
        let own: Vec<String> = self.cur().uncaught[a.above..].iter().filter_map(|f| match f {
            Val::Out { id, .. } => Some(id.clone()),
            Val::In(_) => None,
        }).collect();
        let reach = self.cur().reach.clone().expect("a block with a step that can fail has a reach");
        let untied: Vec<String> = self.cur().created[a.placed..].iter().filter(|id| self.untied(id)).cloned().collect();
        for id in &untied {
            if let Some(steps) = self.cur().past_failure.get(id) {
                if steps.iter().any(|s| own.contains(s)) {
                    self.tie(&reach, id, a.finally)?;
                }
                continue;
            }
            let depth = self.cur().chained.get(id).copied().unwrap_or(0);
            if depth <= a.above {
                continue;
            }
            let taken = self.cur().branch_ties.get(id).cloned();
            if taken.is_some_and(|t| self.needs_the_last_step(&t, depth)) {
                // Tied where the block's trigger is when the block ends, wherever it stands.
                self.frame().chained.insert(id.clone(), 0);
                continue;
            }
            let link = self.link(depth)?.expect("past a step");
            self.tie(&link, id, a.finally)?;
        }
        let f = self.frame();
        let finally = f.uncaught.split_off(a.above);
        let finally_at = f.uncaught_at.split_off(a.above);
        f.links.truncate(a.above);
        f.uncaught.extend(a.failures);
        f.uncaught_at.extend(a.at);
        if !a.links.is_empty() {
            f.links.extend(a.links);
        }
        f.uncaught.extend(finally);
        f.uncaught_at.extend(finally_at);
        if self.http() {
            let depth = self.cur().uncaught.len();
            self.link(depth)?;
        }
        Ok(())
    }

    /// The handler's uncaught failure, for its respond's `failed`: the last of them that arrived,
    /// as JavaScript's last throw is the one that goes on. Only one arrives, but past a `finally`
    /// that failed where its block did, whose failure is the one that goes on (`put_back` puts
    /// its steps past the block's), and for several on one line. (Before stage 3 step 4f, the
    /// first.) None where there is none.
    fn uncaught_failure(&mut self, span: Span) -> R<Option<Val>> {
        while !self.cur().aside.is_empty() {
            self.put_back()?;
        }
        let placed: Vec<String> = self.cur().created.clone();
        let mut all: Vec<Val> = self.cur().uncaught.clone();
        for id in placed.iter().filter(|id| self.uncaught_step(id)) {
            if !all.iter().any(|f| matches!(f, Val::Out { id: i, .. } if i == id)) {
                all.push(self.failed_of(id));
            }
        }
        let mut it = all.into_iter();
        let Some(mut acc) = it.next() else { return Ok(None) };
        for f in it {
            acc = self.node_with("coalesce", &[], &[("a", f), ("b", acc)], span)?;
        }
        Ok(Some(acc))
    }

    /// S2 (2f): a handler that answers no HTTP request (a clock, a file, a mail, a feed, a queue,
    /// a websocket's block, an action) leaves its uncaught failure by an `uncaught` node, whose
    /// output the handler's unit keeps (`templates::UNCAUGHT`): where one arrives the run is a
    /// failed run, with the failure as why, as an exception no one catches ends a JavaScript
    /// handler. An action's starter that awaited it gets a failure (calls.rs). None where nothing
    /// can fail outside a `try`.
    fn uncaught_exit(&mut self, span: Span) -> R<()> {
        let Some(failure) = self.uncaught_failure(span)? else { return Ok(()) };
        let node = self.node("uncaught", &[], span)?;
        let Val::Out { id, .. } = &node else { unreachable!() };
        let id = id.clone();
        self.connect(&failure, &id, "failed", span)
    }

    fn stmt_tied(&mut self, s: &'a Stmt, depth: usize) -> R<()> {
        let Some(after) = &s.after else { return self.stmt_kind(s) };
        let (before, functions, picks) = (self.cur().created.len(), self.placed, self.picked);
        self.stmt_kind(s)?;
        let placed: Vec<String> = self.cur().created[before..].to_vec();
        let line = placed.clone();
        // A call made in a branch of the value bound (`v ?? (await api.get(…)).body`, `c ? ping(x)
        // : undefined`) is made when the value needs it, so the value is held to `after`: where
        // `after` doesn't hold it isn't needed, and the call isn't made.
        let held = match &s.kind {
            StmtKind::Bind { name, .. } if placed.iter().any(|id| self.cur().in_branches.contains(id)) => Some(name),
            _ => None,
        };
        let sinks: Vec<String> = placed.into_iter().filter(|id| self.untied(id)).collect();
        if sinks.is_empty() && held.is_none() {
            // A call of a function is tied whatever the function is (ts.rs `calls_function`): one
            // that only computes has no trigger, and nothing to hold back.
            if self.placed > functions {
                return Ok(());
            }
            // A read of a part is tied whatever it reads (ts.rs `can_fail`): one that is a step's
            // output (`req.json`) is no step, and has nothing to hold back.
            if self.picked > picks {
                return Ok(());
            }
            // What a `catch (e)` gave is nothing already where nothing in its try was reached:
            // no step of its own to tie (ts.rs ties a `let` given it under an `if`).
            if matches!(&s.kind, StmtKind::Bind { value: Expr { kind: ExprKind::Caught { .. }, .. }, .. }) {
                return Ok(());
            }
            return err(after.span, "`after` ties a write or a call to what it names: this statement makes none");
        }
        let made = self.cur().created.len();
        let v = self.expr(after)?;
        let made: Vec<String> = self.cur().created[made..].to_vec();
        self.frame().after_made = made.clone();
        // What `after` reads that can fail (a read in an `if`'s test) is read before the line's
        // sinks, as JavaScript tests an `if` before its body: they are past it, on the chain now
        // (`stmt` places it first). Held only to the chain above the line, a sink under
        // `if (notes[k] === "v" && d)` was tied without that hold, where the text the canvas
        // writes back (`const guard = … ; if (guard !== undefined) …`, a line of its own below the
        // read) holds it: another flow (S2 4, the grids' "nested if").
        let depth = if !sinks.is_empty() && depth == self.cur().uncaught.len() {
            self.chain_past(&made, s.span)?;
            self.cur().uncaught.len()
        } else {
            depth
        };
        if !sinks.is_empty() {
            // Past a step that can fail, what `after` names is held to the chain too,
            // `when(has_value(chain), v)`: reached where both are (2a, 2b). Not where `v` is
            // nothing already wherever the chain would hold the line: `v` needs the value of the
            // last step on the chain, a read tied where its line is reached (S2 4), so a read that
            // failed, or wasn't reached for one above it that failed, leaves `v` nothing. Held
            // anyway, a line written on its own below the read (`if (found !== undefined)
            // reset()`) gave another canvas than the read and the call on one line, which the
            // canvas writes back as two.
            let depth = if self.needs_the_last_step(&v, depth) { 0 } else { depth };
            let link = self.link(depth)?;
            // A sink is past the line's own steps that can fail to its left, as JavaScript reads
            // a line left to right and stops at the part that fails (`stmt`, for what is tied when
            // the block ends): `c ? await api.put(…, { file: files.file(…) }) : undefined` makes
            // the request only where the read didn't fail. Held as what `??` falls back to is
            // (`past_failure`, `tie`).
            for id in &sinks {
                if self.cur().past_failure.contains_key(id) {
                    continue;
                }
                let Some(at) = line.iter().position(|l| l == id) else { continue };
                let own: Vec<String> = line[..at].iter().filter(|l| self.uncaught_step(l)).cloned().collect();
                if !own.is_empty() {
                    self.frame().past_failure.insert(id.clone(), own);
                }
            }
            // A sink in a branch of the line's value (`const got = v ?? ping({})` under the
            // `if`), held to the chain: the hold is outermost, as `tie` holds a branch below a
            // step that can fail, `when(has_value(chain), guard(taken, v))`. Held inside the
            // branch's tie, it read otherwise than the text the canvas writes back for it, where
            // the branch's test and `v` are one value and the `if` on it is held to the chain
            // (`if (guard !== undefined) started = ping({})`): another flow (stage 3, the grids'
            // "after ?? in an if" under a test that has a value where its read failed).
            let in_branch = |me: &Self, id: &String| link.is_some() && !me.cur().past_failure.contains_key(id) && me.cur().branch_ties.contains_key(id);
            // Placed only for a sink it ties: one past the line's own steps that can fail is held
            // by `tie` (below), and a hold left read by nothing is one no text makes, the twin of
            // any other (stage 3: `state.k = { …r, via: reviewed.method }`, its write past the
            // read on its line, left one beside an action's own unread hold).
            let reached = if sinks.iter().all(|id| in_branch(self, id) || self.cur().past_failure.contains_key(id)) {
                None
            } else {
                let tie = match &link {
                    Some(c) => self.held(c.clone(), v.clone(), after.span)?,
                    None => v.clone(),
                };
                Some(self.entered(tie, after.span)?)
            };
            for id in &sinks {
                // What `??` falls back to past a step that can fail is held to that chain by
                // `tie` itself.
                if self.cur().past_failure.contains_key(id) {
                    self.tie_as(&v, id, after.span, true)?;
                } else if in_branch(self, id) {
                    let (c, taken) = (link.clone().expect("in_branch"), self.cur().branch_ties[id].clone());
                    let at = self.spans.get(id).copied().unwrap_or(after.span);
                    let arm = self.node_with("guard", &[], &[("cond", taken), ("value", v.clone())], at)?;
                    let held = self.held(c, arm, after.span)?;
                    let entered = self.entered(held, after.span)?;
                    self.connect(&entered, id, TRIGGER, after.span)?;
                } else {
                    let reached = reached.clone().expect("a sink not in a branch");
                    self.tie(&reached, id, after.span)?;
                }
            }
        }
        if let Some(name) = held {
            // A guard passes its value on only when its condition is `true`. What `after` names
            // is that where it is made of conditions, `when(true, c)`; anything else (what a wait
            // gave, the `x` of an `if (x !== undefined)`) is tested for having a value, or the
            // value would never be made.
            let conditions = matches!(&after.kind, ExprKind::Binary { op: BinOp::When, lhs, .. } if matches!(lhs.kind, ExprKind::Bool(true)));
            let cond = if conditions {
                v
            } else {
                // `has_value(v)`, as ts.rs `has_value` writes it.
                self.node_with("has_value", &[], &[("value", v)], after.span)?
            };
            self.hold(name, cond, after.span)?;
        }
        Ok(())
    }

    /// Whether `v` has no value wherever the `depth`-th step on the chain (`Frame::uncaught`)
    /// failed or wasn't reached: that step is a read tied to where its line is reached (so past
    /// every step above it on the chain), and `v` is made of its value by steps that give nothing
    /// for nothing (a `guard`, a comparison but `===`, which is `false` on one missing side, a
    /// `not`, a field).
    fn needs_the_last_step(&self, v: &Val, depth: usize) -> bool {
        // Any step on the chain, not only the last placed: a read is tied past every step above
        // it whatever is placed below it (tied at the block's end, `tie_block`, the chain may
        // have grown past it).
        if depth == 0 || depth > self.cur().uncaught.len() {
            return false;
        }
        let Some(Val::Out { id: step, .. }) = self.cur().uncaught.get(depth - 1) else { return false };
        // A read is always tied where its line is reached: now, or at the block's end.
        if !self.b.data(step).is_some_and(|d| holon_core::is_read(&d.name)) {
            return false;
        }
        let Val::Out { id, outputs, port, .. } = v else { return false };
        let mut todo = vec![(id.clone(), outputs.get(*port).map(|p| p.name.clone()).unwrap_or_default())];
        let mut seen = HashSet::new();
        while let Some((at, output)) = todo.pop() {
            if at == *step {
                if output != FAILED {
                    return true;
                }
                continue;
            }
            if !seen.insert(at.clone()) {
                continue;
            }
            let Some(d) = self.b.data(&at) else { continue };
            if d.body != crate::canvas::PlacedBody::Primitive {
                continue;
            }
            // Each gives nothing where any of its inputs is nothing.
            let inputs: &[&str] = match d.name.as_str() {
                "guard" => &["cond", "value"],
                "equals" | "compare" => &["a", "b"],
                "not" => &["v"],
                "field" => &["record"],
                _ => &[],
            };
            for input in inputs {
                if let Some((from, out)) = self.b.source(&at, input) {
                    todo.push((from.to_string(), out.to_string()));
                }
            }
        }
        false
    }

    /// What a statement's `after` names, `v`, held to where the statement is reached. In a handler
    /// that is `v` itself: the handler's run began. In a function's body it is `v` only where the
    /// call of the function is reached too, its `trigger` there (`when(v, trigger === trigger)`,
    /// `same_value` so that a trigger of any value counts, `NaN` and `false` alike): JavaScript
    /// runs a function's `if` only when the function is called. Without it, a write or a start
    /// under the function's own `if` was made though the call sat under an `if` that didn't hold
    /// (crates/holon/src/tests/reached.rs, "a function that starts something, called under an if
    /// that doesn't hold").
    fn entered(&mut self, v: Val, span: Span) -> R<Val> {
        if !matches!(self.cur().kind, FrameKind::Holon { .. }) {
            return Ok(v);
        }
        let entered = match self.cur().entered.clone() {
            Some(e) => e,
            None => {
                let t = Val::In(TRIGGER.into());
                let e = self.node_with("same_value", &[], &[("a", t.clone()), ("b", t)], span)?;
                self.frame().entered = Some(e.clone());
                e
            }
        };
        // Two statements under one test, each on its own line (`if (g !== undefined) a(…)` and
        // `if (g !== undefined) b(…)` with a line between), share one tie, as in one `if` block:
        // the printer writes a function's statements so (stage 3 step 4).
        let key = match &v {
            Val::Out { id, port, .. } => Some((id.clone(), *port)),
            _ => None,
        };
        if let Some(t) = key.as_ref().and_then(|k| self.cur().entered_ties.get(k)) {
            return Ok(t.clone());
        }
        let tie = self.node_with("guard", &[], &[("cond", entered), ("value", v)], span)?;
        if let Some(k) = key {
            self.frame().entered_ties.insert(k, tie.clone());
        }
        Ok(tie)
    }

    /// The name `name` bound to its value `when` `cond`: a guard, which runs the value only where
    /// `cond` holds. The guard takes the name.
    fn hold(&mut self, name: &Name, cond: Val, span: Span) -> R<()> {
        let value = self.cur().env.get(&name.text).cloned().expect("bound by the statement");
        let held = self.node_with("guard", &[], &[("cond", cond), ("value", value.clone())], span)?;
        if let (Val::Out { id: inner, .. }, Val::Out { id, .. }) = (&value, &held)
            && self.names.get(inner) == Some(&name.text)
        {
            self.names.remove(inner);
            self.names.insert(id.clone(), name.text.clone());
        }
        if let FrameKind::Holon { bound, .. } = &mut self.frame().kind
            && let Some(b) = bound.get_mut(&name.text)
        {
            b.0 = held.clone();
        }
        if let Val::Out { id, .. } = &held {
            self.frame().name_holds.push(id.clone());
        }
        self.frame().env.insert(name.text.clone(), held);
        Ok(())
    }

    /// The frame ends, its holon still open in the builder: in a handler, a hold of a bound value
    /// that nothing read (`hold`, `const got = c ? rec(k) : 0` with `got` never read) is taken out
    /// first. Read by nothing, it is a step no text makes, and the twin of any other step read by
    /// nothing: beside a route's link past its last step that can fail (placed at once,
    /// `chain_past`), two guards no output reaches, which nothing tells apart, and the deploy
    /// refused the flow (stage 3 step 6: `rec` writes with `++`, a calculation that can fail, so
    /// it can fail). Only in a handler: a function's or a holon's answer is wired out once its
    /// frame has ended, so a hold it answers is read by nothing yet here.
    fn end_frame(&mut self) -> Option<Frame> {
        let handler = matches!(
            self.cur().kind,
            FrameKind::Route { .. }
                | FrameKind::Every { .. }
                | FrameKind::OnFile
                | FrameKind::OnMail
                | FrameKind::OnFeed
                | FrameKind::OnQueue
                | FrameKind::Action { .. }
                | FrameKind::Message { .. }
                | FrameKind::Close
        );
        let holds = std::mem::take(&mut self.frame().name_holds);
        for id in holds.into_iter().filter(|_| handler) {
            if self.b.drop_if_unread(&id) {
                self.names.remove(&id);
                self.spans.remove(&id);
                self.frame().created.retain(|c| *c != id);
            }
        }
        self.frames.pop()
    }

    /// Whether node `id` takes a trigger (a sink, a call, or a holon with one) that nothing feeds
    /// yet. One placed in a branch is tied where the branch is taken (`tie`).
    fn untied(&self, id: &str) -> bool {
        self.b.data(id).is_some_and(|d| d.inputs.iter().any(|p| p.name == TRIGGER))
            && !self.b.is_wired(id, TRIGGER)
            && !self.cur().wiring_in.iter().any(|(_, node, input)| node == id && input == TRIGGER)
    }

    /// Every sink placed in this block and not tied by `after`, tied to `v`: the block's trigger.
    fn tie_block(&mut self, v: &Val, span: Span) -> R<bool> {
        while !self.cur().aside.is_empty() {
            self.put_back()?;
        }
        let untied: Vec<String> = self.cur().created.iter().filter(|id| self.untied(id)).cloned().collect();
        for id in &untied {
            // Past a step that can fail outside a `try`, to the chain its line was read under.
            // (What `??` falls back to past one is held to it by `tie`, outermost.)
            let depth = if self.cur().past_failure.contains_key(id) { 0 } else { self.cur().chained.get(id).copied().unwrap_or(0) };
            // Not to a link where the branch it is in is taken only where that step gave a value
            // (`tie`, `needs_the_last_step`): a link placed for it and left read by nothing is one
            // no text makes (print.rs `Chain::leftover`), where links are placed only as needed.
            let taken = self.cur().branch_ties.get(id).cloned();
            let depth = if taken.is_some_and(|t| self.needs_the_last_step(&t, depth)) { 0 } else { depth };
            let v = self.link(depth)?.unwrap_or_else(|| v.clone());
            self.tie(&v, id, span)?;
        }
        Ok(!untied.is_empty())
    }

    fn stmt_kind(&mut self, s: &'a Stmt) -> R<()> {
        match &s.kind {
            StmtKind::Bind { name, value } => {
                // In a holon, a declared output is bound here.
                let output = match &self.cur().kind {
                    FrameKind::Holon { declared, bound, .. } if declared.contains(&name.text) => Some(bound.contains_key(&name.text)),
                    _ => None,
                };
                if let Some(already) = output {
                    if already {
                        return err(name.span, format!("the output \"{}\" is bound twice", name.text));
                    }
                    let v = self.expr(value)?;
                    if let Val::In(_) = v {
                        return err(value.span, "an output can't be an input passed straight through: put a node between");
                    }
                    let v = self.whole(v, value.span)?;
                    // Bound, the output is also a name the rest of the block reads.
                    self.frame().env.insert(name.text.clone(), v.clone());
                    if let FrameKind::Holon { bound, .. } = &mut self.frame().kind {
                        bound.insert(name.text.clone(), (v, s.span));
                    }
                    return Ok(());
                }
                self.check_bindable(name)?;
                let v = self.expr(value)?;
                if let Val::Out { id, port: 0, explicit: false, .. } = &v {
                    self.names.entry(id.clone()).or_insert_with(|| name.text.clone());
                }
                self.frame().env.insert(name.text.clone(), v);
                Ok(())
            }
            StmtKind::StateWrite { key, value } => {
                self.check_state(&key.text, key.span)?;
                if let Some(first) = self.frame().written.get(&key.text) {
                    return err(key.span, format!("state.{} is written twice (first on line {}); a run writes a key once", key.text, first.start.line));
                }
                self.frame().written.insert(key.text.clone(), s.span);
                let v = self.expr(value)?;
                let w = self.node_with("store_write", &[("key".into(), key.text.clone())], &[("value", v)], s.span)?;
                self.effect(w, s.span)
            }
            StmtKind::CollectionWrite { collection, key, value } => {
                let store = self.check_collection(collection)?;
                let k = self.expr(key)?;
                let k = self.key_text(k, key.span)?;
                let v = self.expr(value)?;
                let named = [(store.param.into(), collection.text.clone())];
                // A file's handle written to a folder is a copy: its bytes go host to host.
                let handle = self.is_handle(&v);
                let w = if store.kind == "folder" && handle {
                    self.node_with("file_copy", &named, &[("name", k), ("from", v)], s.span)?
                } else {
                    self.node_with(store.put, &named, &[(store.key, k), (store.value, v)], s.span)?
                };
                self.effect(w, s.span)
            }
            StmtKind::Delete { collection, key } => {
                let store = self.check_collection(collection)?;
                let k = self.expr(key)?;
                let k = self.key_text(k, key.span)?;
                let w = self.node_with(store.delete, &[(store.param.into(), collection.text.clone())], &[(store.key, k)], s.span)?;
                self.effect(w, s.span)
            }
            StmtKind::Respond(args) => self.respond(args, s.span),
            StmtKind::Expr(e) => {
                let v = self.expr(e)?;
                // A call (a request, another flow's action) is made for what it does, whatever it
                // answers; a clock's throw, `fail`, for the reason it gives the run's log.
                let a_call = matches!(&v, Val::Out { id, .. } if self.b.data(id).is_some_and(|d| CALLS.contains(&d.name.as_str()) || d.name == "fail"));
                if v.effectful() || a_call {
                    return self.effect(v, s.span);
                }
                err(s.span, "a value nobody uses: bind it, or remove it")
            }
        }
    }

    /// The collection or folder `name` is, or why it is neither.
    fn check_collection(&self, name: &Name) -> R<&'static Store> {
        match self.store(&name.text) {
            Some(s) => Ok(s),
            None if self.channels.contains(&name.text) => {
                err(name.span, format!("\"{0}\" is a channel: send on it with {0}.send(…); a route answers with it, return {0}.subscribe()", name.text))
            }
            None => err(name.span, format!("\"{0}\" isn't a collection this flow imports: import {0} from \"collection:{0}\"", name.text)),
        }
    }

    /// Whether `key` is one of the flow's state keys, or the mistake: a key is a name.
    fn check_state(&self, key: &str, span: Span) -> R<()> {
        let name = key.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if !name {
            return err(span, format!("{key:?} isn't a state key: a key is a name (letters, digits and _), as in state.set(last_post, …)"));
        }
        if !self.state.contains(key) {
            return err(span, format!("\"{key}\" isn't one of this flow's state keys"));
        }
        Ok(())
    }

    /// Whether `n` is a declared collection or folder, and which.
    fn store(&self, n: &str) -> Option<&'static Store> {
        if self.collections.contains(n) {
            Some(&COLLECTION)
        } else if self.folders.contains(n) {
            Some(&FOLDER)
        } else {
            None
        }
    }

    /// An effect statement's value: inside a holon it leaves through the boundary as an output,
    /// elsewhere an unconsumed Effect output is exposed and performed by the IR's own rule.
    fn effect(&mut self, v: Val, span: Span) -> R<()> {
        if let FrameKind::Holon { effects, .. } = &mut self.frame().kind {
            effects.push((v, span));
        }
        Ok(())
    }

    fn respond(&mut self, args: &'a [Arg], span: Span) -> R<()> {
        if let FrameKind::Action { node, responded, .. } = &self.cur().kind {
            if let Some(first) = responded {
                return err(span, format!("more than one respond in the action (the first is on line {})", first.start.line));
            }
            let node = node.clone();
            return self.answer(&node, "input", args, span);
        }
        if let FrameKind::Message { node, responded } = &self.cur().kind {
            if let Some(first) = responded {
                return err(span, format!("more than one answer in the message block (the first is on line {})", first.start.line));
            }
            let node = node.clone();
            return self.answer(&node, "request", args, span);
        }
        let request = match &self.cur().kind {
            FrameKind::Route { request, responded } => {
                if let Some(first) = responded {
                    return err(span, format!("more than one respond in the route (the first is on line {})", first.start.line));
                }
                request.clone()
            }
            _ => return err(span, "respond belongs in a route"),
        };
        let (mut status, mut missing, mut body, mut headers): (Option<String>, Option<String>, Option<&Expr>, Option<&Expr>) = (None, None, None, None);
        // A status that isn't a number written out: computed, it feeds the respond's status input.
        let mut status_from: Option<&Expr> = None;
        let mut stream = false;
        let positional: Vec<&Arg> = args.iter().filter(|a| a.name.is_none()).collect();
        for a in args.iter().filter(|a| a.name.is_some()) {
            let n = a.name.as_ref().unwrap();
            match n.text.as_str() {
                "status" => match &a.value.kind {
                    ExprKind::Number { .. } => status = Some(self.status_text(&a.value)?),
                    _ => status_from = Some(&a.value),
                },
                "missing" => missing = Some(self.status_text(&a.value)?),
                "body" => body = Some(&a.value),
                "headers" => headers = Some(&a.value),
                "stream" => match &a.value.kind {
                    ExprKind::Bool(b) => stream = *b,
                    _ => return err(a.value.span, "stream: is true or false"),
                },
                other => return err(n.span, format!("respond has no \"{other}\": a body, then status:, missing:, headers: and stream:")),
            }
        }
        match positional.as_slice() {
            [] => {}
            [one] => {
                let bare_status = args.len() == 1 && matches!(&one.value.kind, ExprKind::Number { value, .. } if (100.0..600.0).contains(value) && value.fract() == 0.0);
                if bare_status {
                    status = Some(self.status_text(&one.value)?);
                } else if body.is_some() {
                    return err(one.value.span, "the body is given twice");
                } else {
                    body = Some(&one.value);
                }
            }
            [_, second, ..] => return err(second.value.span, "respond takes one body; status: and missing: are named"),
        }
        // A streamed reply is the upstream's answer as it arrives: its status and content type are
        // the call's, sent before the run is over, so nothing the run computes can set them. A call
        // that fails (not 2xx) forwards nothing, and the reply is its answer, whole, with its status:
        // the respond's status is wired from the call's. `missing:` is still the answer of a run
        // whose call was never made (an input absent).
        let mut streamed_status = None;
        if stream {
            if let Some(a) = args.iter().find(|a| a.name.as_ref().is_some_and(|n| ["status", "headers"].contains(&n.text.as_str()))) {
                return err(a.value.span, "a streamed reply answers with its call's status and content type: it takes no status: or headers:");
            }
            let Some(id) = body.and_then(|b| self.streamed_call(b)) else {
                return err(body.map_or(span, |b| b.span), "only a streamed call's body can be streamed: return respond(sent.body, { stream: true }), with const sent = api.post(…, { stream: true })");
            };
            streamed_status = Some(id.clone());
            self.streamed = Some(id);
        }
        // A subscription is the whole answer: the stream of the channel's packs, always a 200.
        let subscribing = body.and_then(|b| match &b.kind {
            ExprKind::Method { receiver, method, args } if method.text == "subscribe" && self.channels.contains(&receiver.text) => Some((receiver, args, b.span)),
            _ => None,
        });
        if subscribing.is_some()
            && let Some(a) = args.iter().find(|a| a.name.as_ref().is_some_and(|n| n.text == "status" || n.text == "missing"))
        {
            return err(a.value.span, "a subscription answers 200 with the stream of packs: it takes no status: or missing:");
        }
        let status = status.unwrap_or_else(|| "200".into());
        let missing = missing.unwrap_or_else(|| "404".into());
        if status == "204"
            && let Some(b) = body
        {
            return err(b.span, "a 204 answers with no body");
        }
        // The body's and headers' nodes first, then the respond they feed.
        let body_val = match (subscribing, body) {
            (Some((channel, sub_args, at)), _) => Some((self.subscribe(channel, sub_args, at)?, at)),
            (None, Some(b)) => Some((self.expr(b)?, b.span)),
            // A status alone answers it with an empty body, as one among answers with bodies does
            // (ts.rs's `merge_responses`); a 204 has none to give.
            (None, None) if status != "204" => Some((self.node("const", &[("value".into(), String::new()), ("type".into(), "Text".into())], span)?, span)),
            (None, None) => None,
        };
        let headers_val = match headers {
            Some(h) => Some((self.expr(h)?, h.span)),
            None => None,
        };
        let status_val = match (status_from, streamed_status) {
            (Some(s), _) => Some((self.expr(s)?, s.span)),
            (None, Some(call)) => {
                // Read quietly where the answer came (no step of the text's to fail).
                let record = self.out(&call);
                let params = [("name".into(), "status".into()), ("missing".into(), "nothing".into())];
                Some((self.node_with("field", &params, &[("record", record.clone()), (TRIGGER, record)], span)?, span))
            }
            (None, None) => None,
        };
        let mut params = vec![("status".to_string(), status), ("missing".to_string(), missing)];
        if headers_val.is_some() {
            params.push(("headers".to_string(), "true".to_string()));
        }
        if status_val.is_some() {
            params.push(("status_input".to_string(), "true".to_string()));
        }
        // S2: the route's uncaught failure, answered 500 with its message. A websocket's open
        // block answers as it did (what a starter sees past a failure is not designed, §8.4): its
        // lines below the failure don't run, and its answer is the value it was given.
        let http = self.b.data(&request).is_some_and(|d| d.name == "request");
        let failed = if http { self.uncaught_failure(span)? } else { None };
        if failed.is_some() {
            params.push(("failed".to_string(), "true".to_string()));
        }
        let node = self.node("respond", &params, span)?;
        let Val::Out { id, .. } = &node else { unreachable!() };
        let id = id.clone();
        self.b.wire(&request, "request", &id, "request").or_else(|e| err(span, e))?;
        if let Some(f) = failed {
            self.connect(&f, &id, "failed", span)?;
        }
        if let Some((v, at)) = body_val {
            self.connect(&v, &id, "body", at)?;
        }
        if let Some((v, at)) = headers_val {
            self.connect(&v, &id, "headers", at)?;
        }
        if let Some((v, at)) = status_val {
            self.connect(&v, &id, "status", at)?;
        }
        if let FrameKind::Route { responded, .. } = &mut self.frame().kind {
            *responded = Some(span);
        }
        Ok(())
    }

    /// An action's answer, or a websocket message's: the value alone. An action is run through
    /// Holon, not HTTP, and a message's answer goes back on its connection, so neither has a
    /// status, headers or stream: the respond's envelope is a 200 whose body is the answer. `port`
    /// is the trigger's output the respond reads.
    fn answer(&mut self, trigger: &str, port: &str, args: &'a [Arg], span: Span) -> R<()> {
        let who = if matches!(self.cur().kind, FrameKind::Message { .. }) { "a message block" } else { "an action" };
        if let Some(n) = args.iter().find_map(|a| a.name.as_ref()) {
            return err(n.span, format!("{who} answers with a value alone: status:, missing:, headers: and stream: are a route's"));
        }
        let value = match args {
            [one] => &one.value,
            [] => return err(span, format!("respond gives {who}'s answer: respond with a value")),
            [_, second, ..] => return err(second.value.span, "respond takes one value"),
        };
        let v = self.expr(value)?;
        let node = self.node("respond", &[("status".to_string(), "200".to_string()), ("missing".to_string(), "404".to_string())], span)?;
        let Val::Out { id, .. } = &node else { unreachable!() };
        let id = id.clone();
        self.b.wire(trigger, port, &id, "request").or_else(|e| err(span, e))?;
        self.connect(&v, &id, "body", value.span)?;
        if let FrameKind::Action { responded, .. } | FrameKind::Message { responded, .. } = &mut self.frame().kind {
            *responded = Some(span);
        }
        Ok(())
    }

    /// Whether this block does anything: it places a sink, tied to its trigger or to the value an
    /// `if (x !== undefined)` waits for, or a function with an effect, and no choice makes it only
    /// when it needs it.
    fn does_something(&self) -> bool {
        let f = self.cur();
        // A read of a part or an operator (a comparison, a calculation) takes a trigger only to be
        // computed where its line is reached (stage 3 steps 4 to 6): `const n = f.name > 1` alone
        // still does nothing.
        f.created.iter().any(|id| {
            !f.in_branches.contains(id)
                && self.b.data(id).is_some_and(|d| (d.inputs.iter().any(|p| p.name == TRIGGER) && !holon_core::is_part_read(&d.name) && !holon_core::is_operator(&d.name)) || d.outputs.iter().any(|p| p.ty == WType::Effect))
        })
    }

    /// Whether this block's only effects are calls: it makes one, and writes nothing.
    fn calls_alone(&self) -> bool {
        let f = self.cur();
        let made = |is: &dyn Fn(&crate::canvas::NodeData) -> bool| f.created.iter().any(|id| self.b.data(id).is_some_and(is));
        made(&|d| CALLS.contains(&d.name.as_str())) && !made(&|d| d.outputs.iter().any(|p| p.ty == WType::Effect))
    }

    /// The answer of a route or action whose only effects are calls: 204 with no body, as one
    /// that writes is answered. A call's answer is the far side's, not the block's to give, so
    /// `route_spec` never takes it for the block's answer.
    fn answer_nothing(&mut self, from: &str, port: &str, span: Span) -> R<()> {
        // A route's call that failed outside a `try` is its 500, as its `return`'s would be (S2
        // 2f: an awaited call of another flow's action can fail). Another handler's failure ends
        // at its `uncaught` step (`uncaught_exit`).
        let http = self.b.data(from).is_some_and(|d| d.name == "request");
        let failed = if http { self.uncaught_failure(span)? } else { None };
        let mut params = vec![("status".to_string(), "204".to_string()), ("missing".to_string(), "404".to_string())];
        if failed.is_some() {
            params.push(("failed".to_string(), "true".to_string()));
        }
        let node = self.node("respond", &params, span)?;
        let Val::Out { id, .. } = &node else { unreachable!() };
        let id = id.clone();
        self.b.wire(from, port, &id, "request").or_else(|e| err(span, e))?;
        if let Some(failure) = failed {
            self.connect(&failure, &id, "failed", span)?;
        }
        match &mut self.frame().kind {
            FrameKind::Route { responded, .. } | FrameKind::Action { responded, .. } | FrameKind::Message { responded, .. } => *responded = Some(span),
            _ => {}
        }
        Ok(())
    }

    /// The `http_stream` node `e` is the body of (`sent.body`, `sent` bound to one), if it is.
    fn streamed_call(&self, e: &Expr) -> Option<String> {
        let ExprKind::Field { base, name, .. } = &e.kind else { return None };
        let ExprKind::Name(n) = &base.kind else { return None };
        let Some(Val::Out { id, .. }) = self.cur().env.get(n) else { return None };
        (name.text == "body" && self.b.data(id).is_some_and(|d| d.name == "http_stream" && !piped(d))).then(|| id.clone())
    }

    /// `channel.subscribe(from: "kept")`, a route's answer: the packs sent on the channel from
    /// now on, or (`from: "kept"`) the ones it keeps first.
    fn subscribe(&mut self, channel: &Name, args: &'a [Arg], span: Span) -> R<Val> {
        for a in args {
            match a.name.as_ref().map(|n| n.text.as_str()) {
                Some("from") => {
                    let from = self.literal_text(&a.value)?;
                    if from != "new" && from != "kept" {
                        return err(a.value.span, "from: is \"new\" (packs sent from now on) or \"kept\" (the ones the channel keeps, first)");
                    }
                }
                Some(other) => return err(a.name.as_ref().unwrap().span, format!("subscribe has no \"{other}\": only from: \"new\" or \"kept\"")),
                None => return err(a.value.span, "subscribe takes no value: only from: \"new\" or \"kept\""),
            }
        }
        let u = interface_of("channel_subscribe").expect("a genesis leaf");
        let params: Vec<WParam> = u.params.iter().map(WParam::from_core).collect();
        self.unit_call("channel_subscribe", &[], &params, &[("channel".to_string(), channel.text.clone())], args, span)
    }

    fn status_text(&self, e: &Expr) -> R<String> {
        match &e.kind {
            ExprKind::Number { value, text } if (200.0..600.0).contains(value) && value.fract() == 0.0 => Ok(text.clone()),
            _ => err(e.span, "a status is a number from 200 to 599"),
        }
    }

    // ── routes and holons ────────────────────────────────────────────────────────────────────

    fn route(&mut self, r: &'a RouteDef) -> R<()> {
        let mut params = vec![("method".to_string(), r.method.text.clone()), ("path".to_string(), r.path.text.clone())];
        if let Some(res) = &r.resumes {
            params.push(("resume".into(), res.text.clone()));
        }
        if let Some(log) = &r.log {
            params.push(("log".into(), log.text.clone()));
        }
        let request = self.node("request", &params, r.method.span.to(r.path.span))?;
        let Val::Out { id, .. } = &request else { unreachable!() };
        let id = id.clone();
        self.names.insert(id.clone(), r.request.text.clone());
        let mut frame = Frame::new(FrameKind::Route { request: id.clone(), responded: None });
        if let Val::Out { outputs, .. } = &request {
            let port = outputs.iter().position(|p| p.name == "request").unwrap_or(0);
            frame.reach = Some(Val::Out { id: id.clone(), outputs: outputs.clone(), port, explicit: true });
        }
        frame.created.push(id);
        self.check_name_free(&r.request)?;
        frame.env.insert(r.request.text.clone(), request);
        self.frames.push(frame);
        self.streamed = None;
        for s in &r.body {
            self.stmt(s)?;
        }
        // Every sink of the route is tied to its request (docs/L4s/triggers-L4.md §3).
        let request = self.cur().env.get(&r.request.text).cloned().filter(|v| matches!(v, Val::Out { .. }));
        let request = match request {
            Some(Val::Out { id, outputs, .. }) => Val::Out { port: outputs.iter().position(|p| p.name == "request").unwrap_or(0), id, outputs, explicit: true },
            _ => self.out(&match &self.cur().kind {
                FrameKind::Route { request, .. } => request.clone(),
                _ => unreachable!("a route's frame"),
            }),
        };
        self.tie_block(&request, r.method.span.to(r.path.span))?;
        if let FrameKind::Route { request, responded: None } = &self.cur().kind
            && self.calls_alone()
        {
            let request = request.clone();
            self.answer_nothing(&request, "request", r.method.span.to(r.path.span))?;
        }
        let frame = self.end_frame().expect("the route's frame");
        // A streamed call is forwarded to the caller: the route says so where it answers.
        let streams: Vec<&String> = frame.created.iter().filter(|id| self.b.data(id).is_some_and(|d| d.name == "http_stream" && !piped(d))).collect();
        if streams.len() > 1 {
            return err(r.method.span.to(r.path.span), "a route forwards one streamed call: this one makes several");
        }
        if let Some(id) = streams.first()
            && self.streamed.as_ref() != Some(*id)
        {
            let at = self.spans.get(*id).copied().unwrap_or(r.method.span);
            return err(at, "a streamed call is forwarded to the caller: answer with it, return respond(sent.body, { stream: true })");
        }
        // No respond and no effect: route_spec would refuse it too; say so here, at the route.
        let FrameKind::Route { responded, request } = frame.kind else { unreachable!() };
        self.routes.push((request, frame.created, r.method.span.to(r.path.span)));
        let has_effect = r.body.iter().any(|s| !matches!(s.kind, StmtKind::Bind { .. } | StmtKind::Respond(_)));
        if responded.is_none() && !has_effect {
            return err(r.method.span.to(r.path.span), "the route answers nothing: return something (or write something, answered 204)");
        }
        Ok(())
    }

    /// `every("2s", () => …)`: a clock handler. Its tick node is its trigger, `now` in it the tick's time,
    /// and its sinks are tied to it (docs/L4s/triggers-L4.md §2, §3).
    fn every(&mut self, e: &'a EveryDef) -> R<()> {
        let seconds = if e.seconds.fract() == 0.0 && e.seconds >= 1.0 { number_text(e.seconds) } else { String::new() };
        crate::templates::period(&seconds).or_else(|_| err(e.head, format!("every {}: a clock runs every whole number of seconds, from 1s to 366d", e.text)))?;
        let mut params = vec![("seconds".to_string(), seconds)];
        params.extend(e.log.iter().map(|w| ("log".to_string(), w.text.clone())));
        let tick = self.node("every", &params, e.head)?;
        let Val::Out { id, .. } = &tick else { unreachable!() };
        let id = id.clone();
        let mut frame = Frame::new(FrameKind::Every { tick: id.clone() });
        frame.created.push(id.clone());
        frame.reach = Some(tick.clone());
        self.frames.push(frame);
        for s in &e.body {
            if let StmtKind::Respond(_) = s.kind {
                return err(s.span, "respond belongs in a route: a clock answers nobody");
            }
            self.stmt(s)?;
        }
        self.tie_block(&tick, e.head)?;
        self.uncaught_exit(e.head)?;
        let does = self.does_something();
        let frame = self.end_frame().expect("the block's frame");
        if !does {
            return err(e.head, "the handler does nothing: write something in it (state, a collection, a channel)");
        }
        self.ticks.push((id, frame.created, e.head, ("the tick", "now".into())));
        Ok(())
    }

    /// `on.file.created(inbox, (f) => …)`: a file handler. Its `on_file` node is its trigger, `f` in it the
    /// file's handle, and its sinks are tied to it (docs/L4s/triggers-L4.md §2, §3).
    fn on_file(&mut self, o: &'a OnFileDef) -> R<()> {
        let mut params = vec![("folder".to_string(), o.on.folder.clone())];
        if o.on.deleted {
            params.push(("on".into(), "deleted".into()));
        }
        if let Some(m) = &o.on.matching {
            params.push(("matching".into(), m.clone()));
        }
        params.extend(o.log.iter().map(|w| ("log".to_string(), w.text.clone())));
        let file = self.node("on_file", &params, o.head)?;
        let Val::Out { id, .. } = &file else { unreachable!() };
        let id = id.clone();
        // A handle: written to a folder, it is copied; sent, it goes by handle.
        self.arrivals.insert(id.clone());
        self.names.insert(id.clone(), o.file.text.clone());
        self.check_name_free(&o.file)?;
        let mut frame = Frame::new(FrameKind::OnFile);
        frame.created.push(id.clone());
        frame.reach = Some(file.clone());
        frame.env.insert(o.file.text.clone(), file.clone());
        self.frames.push(frame);
        for s in &o.body {
            if let StmtKind::Respond(_) = s.kind {
                return err(s.span, "respond belongs in a route: a file's run answers nobody");
            }
            self.stmt(s)?;
        }
        self.tie_block(&file, o.head)?;
        self.uncaught_exit(o.head)?;
        let does = self.does_something();
        let frame = self.end_frame().expect("the block's frame");
        if !does {
            return err(o.head, "the handler does nothing: write something in it (a folder, state, a channel)");
        }
        self.ticks.push((id, frame.created, o.head, ("the file", o.file.text.clone())));
        Ok(())
    }

    /// `on.mail(remit, (m) => …)`: a mail handler. Its `on_mail` node is its trigger, `m` in it the
    /// message, and its sinks are tied to it (host-capabilities L4 §5.2.4).
    fn on_mail(&mut self, o: &'a OnMailDef) -> R<()> {
        let mut params = vec![("mail".to_string(), o.mail.clone())];
        params.extend(o.log.iter().map(|w| ("log".to_string(), w.text.clone())));
        let message = self.node("on_mail", &params, o.head)?;
        let Val::Out { id, .. } = &message else { unreachable!() };
        let id = id.clone();
        self.names.insert(id.clone(), o.message.text.clone());
        self.check_name_free(&o.message)?;
        let mut frame = Frame::new(FrameKind::OnMail);
        frame.created.push(id.clone());
        frame.reach = Some(message.clone());
        frame.env.insert(o.message.text.clone(), message.clone());
        self.frames.push(frame);
        for s in &o.body {
            if let StmtKind::Respond(_) = s.kind {
                return err(s.span, "respond belongs in a route: a message's run answers nobody");
            }
            self.stmt(s)?;
        }
        self.tie_block(&message, o.head)?;
        self.uncaught_exit(o.head)?;
        let does = self.does_something();
        let frame = self.end_frame().expect("the block's frame");
        if !does {
            return err(o.head, "the handler does nothing: write something in it (state, a collection, a channel)");
        }
        self.ticks.push((id, frame.created, o.head, ("the message", o.message.text.clone())));
        Ok(())
    }

    /// `on.feed(prices, (e) => …)`: a feed handler. Its `on_feed` node is its trigger, `e` in it the
    /// event, and its sinks are tied to it (host-capabilities L4 §5.9.2).
    fn on_feed(&mut self, o: &'a OnFeedDef) -> R<()> {
        let mut params = vec![("feed".to_string(), o.feed.clone())];
        params.extend(o.log.iter().map(|w| ("log".to_string(), w.text.clone())));
        let event = self.node("on_feed", &params, o.head)?;
        let Val::Out { id, .. } = &event else { unreachable!() };
        let id = id.clone();
        self.names.insert(id.clone(), o.event.text.clone());
        self.check_name_free(&o.event)?;
        let mut frame = Frame::new(FrameKind::OnFeed);
        frame.created.push(id.clone());
        frame.reach = Some(event.clone());
        frame.env.insert(o.event.text.clone(), event.clone());
        self.frames.push(frame);
        for s in &o.body {
            if let StmtKind::Respond(_) = s.kind {
                return err(s.span, "respond belongs in a route: an event's run answers nobody");
            }
            self.stmt(s)?;
        }
        self.tie_block(&event, o.head)?;
        self.uncaught_exit(o.head)?;
        let does = self.does_something();
        let frame = self.end_frame().expect("the block's frame");
        if !does {
            return err(o.head, "the handler does nothing: write something in it (state, a collection, a channel)");
        }
        self.ticks.push((id, frame.created, o.head, ("the event", o.event.text.clone())));
        Ok(())
    }

    /// `on.queue(payouts, (m) => …)`: a queue handler. Its `on_queue` node is its trigger, `m` in it
    /// the message, and its sinks are tied to it (host-capabilities L4 §5.9.9).
    fn on_queue(&mut self, o: &'a OnQueueDef) -> R<()> {
        let mut params = vec![("queue".to_string(), o.queue.clone())];
        params.extend(o.log.iter().map(|w| ("log".to_string(), w.text.clone())));
        let message = self.node("on_queue", &params, o.head)?;
        let Val::Out { id, .. } = &message else { unreachable!() };
        let id = id.clone();
        self.names.insert(id.clone(), o.message.text.clone());
        self.check_name_free(&o.message)?;
        let mut frame = Frame::new(FrameKind::OnQueue);
        frame.created.push(id.clone());
        frame.reach = Some(message.clone());
        frame.env.insert(o.message.text.clone(), message.clone());
        self.frames.push(frame);
        for s in &o.body {
            if let StmtKind::Respond(_) = s.kind {
                return err(s.span, "respond belongs in a route: a message's run answers nobody");
            }
            self.stmt(s)?;
        }
        self.tie_block(&message, o.head)?;
        self.uncaught_exit(o.head)?;
        let does = self.does_something();
        let frame = self.end_frame().expect("the block's frame");
        if !does {
            return err(o.head, "the handler does nothing: write something in it (state, a collection, a queue)");
        }
        self.ticks.push((id, frame.created, o.head, ("the message", o.message.text.clone())));
        Ok(())
    }

    /// `route.websocket("/room/:name", { open, message, close })`: a `websocket` node for each
    /// block, its trigger, the block's parameter in it the record, and its sinks tied to it
    /// (host-capabilities L4 §5.12.14). `open` answers as a route does, `message` with a value
    /// alone, as an action does, and `close` nobody.
    fn websocket(&mut self, w: &'a WebSocketDef) -> R<()> {
        for b in &w.blocks {
            let on = b.on.text.as_str();
            let mut params = vec![("path".to_string(), w.path.text.clone()), ("on".to_string(), on.to_string())];
            params.extend(b.log.iter().map(|l| ("log".to_string(), l.text.clone())));
            let head = b.on.span;
            let node = self.node("websocket", &params, head)?;
            let Val::Out { id, .. } = &node else { unreachable!() };
            let id = id.clone();
            self.names.insert(id.clone(), b.param.text.clone());
            self.check_name_free(&b.param)?;
            let kind = match on {
                "open" => FrameKind::Route { request: id.clone(), responded: None },
                "message" => FrameKind::Message { node: id.clone(), responded: None },
                _ => FrameKind::Close,
            };
            let mut frame = Frame::new(kind);
            frame.created.push(id.clone());
            frame.reach = Some(node.clone());
            frame.env.insert(b.param.text.clone(), node.clone());
            self.frames.push(frame);
            self.streamed = None;
            self.socket = true;
            for s in &b.body {
                if let (StmtKind::Respond(_), "close") = (&s.kind, on) {
                    return err(s.span, "a close block answers nobody: the connection is gone");
                }
                self.stmt(s)?;
            }
            self.socket = false;
            self.tie_block(&node, head)?;
            self.uncaught_exit(head)?;
            let does = self.does_something();
            let unanswered = matches!(self.cur().kind, FrameKind::Route { responded: None, .. } | FrameKind::Message { responded: None, .. } | FrameKind::Close);
            if unanswered && self.calls_alone() {
                // A call's answer is the far side's: the block's is nothing, as one that writes.
                self.answer_nothing(&id, "request", head)?;
            }
            let frame = self.end_frame().expect("the block's frame");
            if let Some(stream) = frame.created.iter().find(|id| self.b.data(id).is_some_and(|d| d.name == "http_stream" && !piped(d))) {
                let at = self.spans.get(stream).copied().unwrap_or(head);
                return err(at, "a streamed call is a route's: a websocket's block answers with a value, or (open) a subscription");
            }
            let responded = match frame.kind {
                FrameKind::Route { responded, .. } | FrameKind::Message { responded, .. } => responded,
                _ => None,
            };
            if responded.is_none() && !does {
                return err(
                    head,
                    match on {
                        "open" => "the open block does nothing: return something, or write something (without open, a connection is accepted as it comes)",
                        "message" => "the message block does nothing: return something to send back, or write something (state, a collection, a channel)",
                        _ => "the close block does nothing: write something in it (state, a collection, a channel)",
                    },
                );
            }
            let what = match on {
                "open" => "the request",
                "message" => "the message",
                _ => "the close",
            };
            self.ticks.push((id, frame.created, head, (what, b.param.text.clone())));
        }
        Ok(())
    }

    /// `export const reset = action((input) => …)`: an action, run by hand by its name. Its `action`
    /// node is its trigger, `input` in it what was sent, and its sinks are tied to it
    /// (docs/L4s/triggers-L4.md §2, §3); what it returns answers.
    fn action(&mut self, a: &'a ActionDef) -> R<()> {
        crate::templates::action_name(&[WParam::frozen("name", &a.name.text)]).or_else(|e| err(a.name.span, e))?;
        let mut params = vec![("name".to_string(), a.name.text.clone())];
        params.extend(a.log.iter().map(|w| ("log".to_string(), w.text.clone())));
        let node = self.node("action", &params, a.head)?;
        let Val::Out { id, .. } = &node else { unreachable!() };
        let id = id.clone();
        self.names.insert(id.clone(), a.input.text.clone());
        self.check_name_free(&a.input)?;
        let mut frame = Frame::new(FrameKind::Action { node: id.clone(), responded: None });
        frame.created.push(id.clone());
        frame.reach = Some(node.clone());
        frame.env.insert(a.input.text.clone(), node.clone());
        self.frames.push(frame);
        for s in &a.body {
            self.stmt(s)?;
        }
        self.tie_block(&node, a.head)?;
        self.uncaught_exit(a.head)?;
        let does = self.does_something();
        if let FrameKind::Action { responded: None, .. } = &self.cur().kind
            && self.calls_alone()
        {
            self.answer_nothing(&id, "input", a.head)?;
        }
        let frame = self.end_frame().expect("the block's frame");
        let FrameKind::Action { responded, .. } = frame.kind else { unreachable!() };
        if responded.is_none() && !does {
            return err(a.head, "the action does nothing: return something, or write something (state, a collection, a channel)");
        }
        self.ticks.push((id, frame.created, a.head, ("what was sent", a.input.text.clone())));
        Ok(())
    }

    fn check_name_free(&self, name: &Name) -> R<()> {
        let n = name.text.as_str();
        if interface_of(n).is_some() || templates::is_template(n) || RESERVED.contains(&n) || self.store(n).is_some() || self.databases.contains(n) || self.channels.contains(n) || self.mails.contains(n) || self.feeds.contains(n) || self.queues.contains(n) || self.is_def(n) {
            return err(name.span, format!("\"{n}\" is taken; pick another name"));
        }
        Ok(())
    }

    /// A function's port may be called after a leaf (`sum`: a name in scope wins over a leaf), but
    /// not after a keyword, a collection or a function.
    fn check_port_name(&self, name: &Name) -> R<()> {
        let n = name.text.as_str();
        if RESERVED.contains(&n) || self.store(n).is_some() || self.databases.contains(n) || self.channels.contains(n) || self.mails.contains(n) || self.feeds.contains(n) || self.queues.contains(n) || self.is_def(n) {
            return err(name.span, format!("\"{n}\" is taken; pick another name for the port"));
        }
        Ok(())
    }

    /// The holon `name`, lowered once, on first use.
    fn holon(&mut self, name: &str, at: Span) -> R<Holon> {
        if let Some(h) = self.holons.get(name) {
            return Ok(h.clone());
        }
        let Some(def) = self.defs.get(name).copied() else {
            if let Some(js) = self.js_defs.get(name).copied() {
                return self.js_node(js);
            }
            return err(at, format!("no function \"{name}\""));
        };
        if !self.in_progress.insert(name.to_string()) {
            return err(at, format!("the function \"{name}\" calls itself: a function can't contain itself"));
        }
        self.b.begin_holon(name);
        let declared: Vec<String> = def.outputs.iter().map(|p| p.name.text.clone()).collect();
        let mut frame = Frame::new(FrameKind::Holon { declared: declared.clone(), bound: HashMap::new(), effects: vec![] });
        for p in &def.inputs {
            self.check_port_name(&p.name)?;
            if frame.env.insert(p.name.text.clone(), Val::In(p.name.text.clone())).is_some() {
                return err(p.name.span, format!("the input \"{}\" is declared twice", p.name.text));
            }
            if let Some(t) = &p.ty {
                frame.types.insert(p.name.text.clone(), written_type(t));
            }
        }
        for p in &def.outputs {
            self.check_port_name(&p.name)?;
            if p.name.text == FAILED {
                return err(p.name.span, format!("\"{FAILED}\" is the output a function's failure leaves by: pick another name"));
            }
            if def.inputs.iter().any(|i| i.name.text == p.name.text) || declared.iter().filter(|d| **d == p.name.text).count() > 1 {
                return err(p.name.span, format!("the port \"{}\" is declared twice", p.name.text));
            }
        }
        // S2 (2b): its lines past a step that can fail outside a `try` are reached where that step
        // didn't fail, as a handler's are; its reach is its own trigger.
        frame.reach = Some(Val::In(TRIGGER.into()));
        self.frames.push(frame);
        let mut result = self.holon_body(def);
        // Its sinks are tied to its trigger: the input named so when it declares one, else one it
        // gets last, which a placement ties to the block it is placed in.
        let mut implicit_trigger = false;
        if result.is_ok() {
            result = self.tie_own(def.name.span);
        }
        // Its uncaught failure leaves by an output of its own, `failed`, as a step that can fail
        // gives one: the call of it is such a step, so a failure in it ends its caller's lines too,
        // as JavaScript's throw goes up through the call.
        let mut failure: Option<Val> = None;
        if result.is_ok() {
            match self.uncaught_failure(def.name.span) {
                Ok(f) => failure = f,
                Err(e) => result = Err(e),
            }
        }
        if result.is_ok() {
            implicit_trigger = !def.inputs.iter().any(|p| p.name.text == TRIGGER) && self.cur().wiring_in.iter().any(|(port, _, _)| port == TRIGGER);
        }
        let frame = self.end_frame().expect("the holon's frame");
        self.in_progress.remove(name);
        result?;
        let FrameKind::Holon { bound, effects, .. } = frame.kind else { unreachable!() };
        let mut wiring_in = frame.wiring_in;
        let mut wiring_out = frame.wiring_out;
        let holon = {
            // Every input used, every declared output bound.
            for p in &def.inputs {
                if !wiring_in.iter().any(|(port, _, _)| *port == p.name.text) {
                    return err(p.name.span, format!("the input \"{}\" is never used", p.name.text));
                }
            }
            let mut outputs: Vec<HolonPort> = Vec::new();
            for p in &def.outputs {
                let port = HolonPort { name: p.name.text.clone(), unit: p.unit.clone() };
                if let Some((v, span)) = bound.get(&p.name.text) {
                    let Val::Out { id, outputs: outs, port: k, .. } = v else { unreachable!("checked when bound") };
                    let output = outs.get(*k).map(|o| o.name.clone()).unwrap_or_else(|| "out".into());
                    let _ = span;
                    wiring_out.push((id.clone(), output, p.name.text.clone()));
                } else if !wiring_out.iter().any(|(_, _, port)| *port == p.name.text) {
                    return err(p.name.span, format!("the output \"{}\" is never bound", p.name.text));
                }
                outputs.push(port);
            }
            // Effects written as statements leave as outputs too, named after their leaves.
            let mut counts: HashMap<String, usize> = HashMap::new();
            for (v, span) in &effects {
                let Val::Out { id, outputs: outs, port, .. } = v else { continue };
                let leaf = self.b.data(id).map(|d| d.name.clone()).unwrap_or_default();
                let base = match leaf.as_str() {
                    "collection_put" => "put",
                    "collection_delete" => "delete",
                    "file_write" => "written",
                    "file_copy" => "copied",
                    "file_create" | "file_create_copy" => "created",
                    "file_delete" => "deleted",
                    "store_write" => "write",
                    "egress" | "channel_send" => "sent",
                    _ => "effect",
                };
                let n = counts.entry(base.to_string()).or_insert(0);
                *n += 1;
                let mut pname = if *n == 1 { base.to_string() } else { format!("{base}_{n}") };
                while outputs.iter().any(|o| o.name == pname) {
                    pname.push('_');
                }
                let output = outs.get(*port).map(|o| o.name.clone()).unwrap_or_else(|| "out".into());
                let _ = span;
                wiring_out.push((id.clone(), output, pname.clone()));
                outputs.push(HolonPort { name: pname, unit: None });
            }
            // So do the effects nothing in it reads: a function it places whose writes it doesn't
            // return, or a write bound and not used. A handler's group exposes them by the IR's
            // rule (§5.10); a holon's boundary names them, after the port they left their own by.
            for (id, output) in self.b.unread_effects() {
                if wiring_out.iter().any(|(node, out, _)| *node == id && *out == output) {
                    continue;
                }
                let mut pname = output.clone();
                let mut n = 1;
                while outputs.iter().any(|o| o.name == pname) || def.inputs.iter().any(|i| i.name.text == pname) {
                    n += 1;
                    pname = format!("{output}_{n}");
                }
                wiring_out.push((id, output, pname.clone()));
                outputs.push(HolonPort { name: pname, unit: None });
            }
            // And the answers of the calls tied to its trigger, read or not: a call is made when
            // the run reaches its statement, whatever reads its answer. A handler's group exposes
            // them by the IR's rule (core's `default_spec`); a holon's boundary names them, so
            // it is entered for them even where nothing reads what it returns. One made in a
            // branch is tied where the branch is taken, and named too.
            for id in &frame.created {
                let Some(d) = self.b.data(id) else { continue };
                let answers: Vec<String> = match &d.body {
                    // A list method whose function does something is made as a call is.
                    PlacedBody::Primitive if CALLS.contains(&d.name.as_str()) || (PASSES_EXTRA.contains(&d.name.as_str()) && (holon_core::given_nothing(&d.name).is_none() || crate::wire::frozen_value(&d.params, "fn").is_some_and(|f| !f.is_empty()))) => {
                        let tied = self.b.is_wired(id, TRIGGER) || wiring_in.iter().any(|(_, node, input)| node == id && input == TRIGGER);
                        // Not its failure (`failed`): reached only through a catch; the reader wires none yet (S2 step 1).
                        if tied { d.outputs.iter().filter(|o| o.name != FAILED).map(|o| o.name.clone()).collect() } else { vec![] }
                    }
                    PlacedBody::Composite { hash } => self.b.call_outputs_of(hash),
                    _ => vec![],
                };
                for output in answers {
                    if wiring_out.iter().any(|(node, out, _)| node == id && *out == output) {
                        continue;
                    }
                    let pname = call_port(|n| outputs.iter().any(|o| o.name == n) || def.inputs.iter().any(|i| i.name.text == n));
                    wiring_out.push((id.clone(), output, pname.clone()));
                    outputs.push(HolonPort { name: pname, unit: None });
                }
            }
            if let Some(Val::Out { id, outputs: outs, port, .. }) = &failure {
                let output = outs.get(*port).map(|o| o.name.clone()).unwrap_or_else(|| "out".into());
                wiring_out.push((id.clone(), output, FAILED.into()));
                outputs.push(HolonPort { name: FAILED.into(), unit: None });
            }
            let mut inputs: Vec<HolonPort> = def.inputs.iter().map(|p| HolonPort { name: p.name.text.clone(), unit: p.unit.clone() }).collect();
            if implicit_trigger {
                inputs.push(HolonPort { name: TRIGGER.into(), unit: None });
            }
            // Inputs in declared order, as the boundary lists them.
            wiring_in.sort_by_key(|(port, _, _)| inputs.iter().position(|p| p.name == *port));
            self.b.end_holon_exact(name, &inputs, &outputs, &wiring_in, &wiring_out).or_else(|e| err(def.name.span, e))?
        };
        self.holons.insert(name.to_string(), holon.clone());
        Ok(holon)
    }

    /// The sinks placed in a function's body and not tied by `after`, tied to its own trigger: the
    /// input named so, which a placement ties to the block it is placed in, or a list method to
    /// the block it is called in and passes on to each item's application.
    ///
    /// A call in a branch of a choice (`x ? ping(x) : 0`) is tied to the call of the function and
    /// the branch being taken (`tie`), as JavaScript evaluates it; its answer is one the function
    /// names (`call_outputs`), so it is made whatever reads it (reached's cases 9 and 14).
    fn tie_own(&mut self, span: Span) -> R<()> {
        self.tie_block(&Val::In(TRIGGER.into()), span)?;
        Ok(())
    }

    /// What a list method's function makes and nothing in it reads (a write, a send, a call of a
    /// function of the flow that writes, a list method's inside it), as outputs of its own after
    /// its answer `out` (fed by `answer`): the list method hands them out (core's `DID`).
    fn handed_effects(&self, answer: (&str, &str), outputs: &mut Vec<HolonPort>, wiring_out: &mut Vec<(String, String, String)>) {
        for (id, output) in self.b.unread_effects() {
            if (id.as_str(), output.as_str()) == answer || wiring_out.iter().any(|(node, out, _)| *node == id && *out == output) {
                continue;
            }
            let mut pname = output.clone();
            let mut n = 1;
            while outputs.iter().any(|o| o.name == pname) {
                n += 1;
                pname = format!("{output}_{n}");
            }
            wiring_out.push((id, output, pname.clone()));
            outputs.push(HolonPort { name: pname, unit: None });
        }
    }

    /// A `js` node (docs/L4s/js-node-L4.md §3): a composite the printer can read back, over the
    /// engine module placed by hash. The source the engine compiles is `(inputs) => { body }`,
    /// assembled here from the declared names, so ports and source can't disagree; the arguments
    /// travel as one list; the engine's `{ value }` is read by `field`, once more per output when
    /// there are several. A budget instantiates the engine under it (its params), so the same
    /// body under two budgets is two units.
    ///
    /// A call that runs and can't give its value fails on its line (S2 step 5), as a throw does:
    /// the composite takes its reach (a `trigger`, tied where it is placed, handed to the engine)
    /// and gives `failed` last, the first of the engine's own failure (its fuel, its memory, a
    /// trap: core's `module_failure`, in a js call's words by its `call` param) and the body's,
    /// built from the engine's `{ error }` (a throw, a value that can't cross) by `fail`, reached
    /// only where there is one: "the js call failed (threw): TypeError: ...".
    fn js_node(&mut self, def: &'a JsDef) -> R<Holon> {
        let name = def.name.text.as_str();
        for p in def.inputs.iter().chain(&def.outputs) {
            self.check_port_name(&p.name)?;
            if p.name.text == TRIGGER || p.name.text == FAILED {
                return err(p.name.span, format!("\"{}\" is a port every js function has of its own: pick another name", p.name.text));
            }
        }
        let mut seen = HashSet::new();
        for p in def.inputs.iter().chain(&def.outputs) {
            if !seen.insert(p.name.text.as_str()) {
                return err(p.name.span, format!("the port \"{}\" is declared twice", p.name.text));
            }
        }
        if def.body.trim().is_empty() {
            return err(def.body_span, "the js body is empty: return something");
        }
        self.b.begin_holon(name);
        let src = self.b.node("const", &[("value".into(), js_source(def)), ("type".into(), "Text".into())], None).or_else(|e| err(def.span, e))?;
        // The arguments as one list: `list` for two or more, `cons` onto an empty list for one,
        // the empty list itself for none (`list` fails closed on a missing input).
        let empty = || [("value".to_string(), "[]".to_string()), ("type".to_string(), "Json".to_string())];
        let (args, arg_ports): (String, Vec<String>) = match def.inputs.len() {
            0 => (self.b.node("const", &empty(), None).or_else(|e| err(def.span, e))?, vec![]),
            1 => {
                let none = self.b.node("const", &empty(), None).or_else(|e| err(def.span, e))?;
                let cons = self.b.node("cons", &[], None).or_else(|e| err(def.span, e))?;
                self.b.wire(&none, "out", &cons, "list").or_else(|e| err(def.span, e))?;
                (cons, vec!["item".into()])
            }
            n => {
                let list = self.b.node("list", &[], None).or_else(|e| err(def.span, e))?;
                self.b.arity(&list, n).or_else(|e| err(def.span, e))?;
                let ports = self.b.data(&list).map(|d| d.inputs.iter().map(|p| p.name.clone()).collect()).unwrap_or_default();
                (list, ports)
            }
        };
        let (fuel, memory) = (def.fuel.as_ref().map(|b| b.value), def.memory.as_ref().map(|b| b.value));
        let engine = self.b.place_js_engine(fuel, memory).or_else(|e| err(def.span, e))?;
        self.b.wire(&src, "out", &engine, "source").or_else(|e| err(def.span, e))?;
        self.b.wire(&args, "out", &engine, "args").or_else(|e| err(def.span, e))?;
        // The engine's answer, read quietly where it came (no step of the text's to fail).
        let quiet = |name: &str| [("name".to_string(), name.to_string()), ("missing".to_string(), "nothing".to_string())];
        let value = self.b.node("field", &quiet("value"), None).or_else(|e| err(def.span, e))?;
        self.b.wire(&engine, "result", &value, "record").or_else(|e| err(def.span, e))?;
        self.b.wire(&engine, "result", &value, TRIGGER).or_else(|e| err(def.span, e))?;
        // The body's own failure: the engine's `{ error }`, reached only where it is there.
        let error = self.b.node("field", &quiet("error"), None).or_else(|e| err(def.span, e))?;
        self.b.wire(&engine, "result", &error, "record").or_else(|e| err(def.span, e))?;
        self.b.wire(&engine, "result", &error, TRIGGER).or_else(|e| err(def.span, e))?;
        let words = format!("{}: ", holon_core::module_failed_words(Some(crate::modules::JS_ENGINE), "threw"));
        let prefix = self.b.node("const", &[("value".into(), words), ("type".into(), "Text".into())], None).or_else(|e| err(def.span, e))?;
        // Its message, the words and the error joined, made where the error is there.
        let message = self.b.node("add", &[], None).or_else(|e| err(def.span, e))?;
        self.b.wire(&prefix, "out", &message, "a").or_else(|e| err(def.span, e))?;
        self.b.wire(&error, "out", &message, "b").or_else(|e| err(def.span, e))?;
        self.b.wire(&error, "out", &message, TRIGGER).or_else(|e| err(def.span, e))?;
        let threw = self.b.node("fail", &[], None).or_else(|e| err(def.span, e))?;
        self.b.wire(&message, "out", &threw, "message").or_else(|e| err(def.span, e))?;
        self.b.wire(&error, "out", &threw, TRIGGER).or_else(|e| err(def.span, e))?;
        let failed = self.b.node("coalesce", &[], None).or_else(|e| err(def.span, e))?;
        self.b.wire(&engine, FAILED, &failed, "a").or_else(|e| err(def.span, e))?;
        self.b.wire(&threw, FAILED, &failed, "b").or_else(|e| err(def.span, e))?;
        let mut wiring_out: Vec<(String, String, String)> = Vec::new();
        if def.outputs.len() == 1 {
            wiring_out.push((value.clone(), "out".into(), def.outputs[0].name.text.clone()));
        } else {
            for p in &def.outputs {
                let f = self.b.node("field", &quiet(&p.name.text), None).or_else(|e| err(def.span, e))?;
                self.b.wire(&value, "out", &f, "record").or_else(|e| err(def.span, e))?;
                self.b.wire(&value, "out", &f, TRIGGER).or_else(|e| err(def.span, e))?;
                wiring_out.push((f, "out".into(), p.name.text.clone()));
            }
        }
        wiring_out.push((failed.clone(), "out".into(), FAILED.into()));
        let mut wiring_in: Vec<(String, String, String)> = def.inputs.iter().zip(&arg_ports).map(|(p, port)| (p.name.text.clone(), args.clone(), port.clone())).collect();
        wiring_in.push((TRIGGER.into(), engine.clone(), TRIGGER.into()));
        let mut inputs: Vec<HolonPort> = def.inputs.iter().map(|p| HolonPort { name: p.name.text.clone(), unit: None }).collect();
        inputs.push(HolonPort { name: TRIGGER.into(), unit: None });
        let mut outputs: Vec<HolonPort> = def.outputs.iter().map(|p| HolonPort { name: p.name.text.clone(), unit: None }).collect();
        outputs.push(HolonPort { name: FAILED.into(), unit: None });
        for id in [&src, &args, &engine, &value, &error, &prefix, &message, &threw, &failed] {
            self.spans.insert(id.clone(), def.span);
        }
        let holon = self.b.end_holon_exact(name, &inputs, &outputs, &wiring_in, &wiring_out).or_else(|e| err(def.name.span, e))?;
        self.holons.insert(name.to_string(), holon.clone());
        Ok(holon)
    }

    fn holon_body(&mut self, def: &'a HolonDef) -> R<()> {
        for s in &def.body {
            self.stmt(s)?;
        }
        Ok(())
    }

    /// Place the holon `name` as a node, its inputs wired from `args`.
    fn place(&mut self, name: &Name, args: &'a [Arg], span: Span) -> R<Val> {
        let h = self.holon(&name.text, name.span)?;
        let mut given: Vec<Option<&'a Expr>> = vec![None; h.inputs.len()];
        // Positional arguments fill the inputs in order, the trigger aside: the block ties it.
        let fillable: Vec<usize> = (0..h.inputs.len()).filter(|&k| h.inputs[k].name != TRIGGER).collect();
        let mut positional = 0;
        for a in args {
            match &a.name {
                None => {
                    let Some(&k) = fillable.get(positional) else {
                        return err(a.value.span, format!("\"{}\" takes {} inputs", name.text, fillable.len()));
                    };
                    given[k] = Some(&a.value);
                    positional += 1;
                }
                Some(n) => match h.inputs.iter().position(|p| p.name == n.text) {
                    Some(k) if given[k].is_none() => given[k] = Some(&a.value),
                    Some(_) => return err(n.span, format!("\"{}\" is given twice", n.text)),
                    None => return err(n.span, format!("\"{}\" has no input \"{}\" (a function takes no params)", name.text, n.text)),
                },
            }
        }
        let vals: Vec<(String, Val)> = h
            .inputs
            .iter()
            .zip(&given)
            .filter(|(p, g)| g.is_some() || p.name != TRIGGER)
            .map(|(p, g)| match g {
                Some(e) => Ok((p.name.clone(), self.expr(e)?)),
                None => err(span, format!("\"{}\": the input \"{}\" can't be left out", name.text, p.name)),
            })
            .collect::<R<_>>()?;
        let id = self.b.place(&h, None);
        self.placed += 1;
        if self.cur().branches > 0 && h.inputs.iter().any(|p| p.name == TRIGGER) {
            self.frame().branch_fns.push(id.clone());
        }
        self.spans.insert(id.clone(), span);
        self.frame().created.push(id.clone());
        for (port, v) in &vals {
            self.connect(v, &id, port, span)?;
        }
        Ok(self.out(&id))
    }

    /// A function: an anonymous holon with the parameters as inputs, then each name it uses from
    /// around it, and the body as its one output. Its hash, as a `fn` param; how many inputs it
    /// takes; and the values of the names it captured, for the call to pass.
    fn lambda(&mut self, params: &'a [Name], body: &'a Expr, span: Span) -> R<Applied> {
        self.lambdas += 1;
        let name = format!("fn_{}", self.lambdas);
        self.b.begin_holon(&name);
        let mut frame = Frame::new(FrameKind::Lambda { captures: vec![] });
        // S2 3: a step in it that can fail ends the function where it fails, and its failure
        // leaves by an output of its own, `failed`, which its list method gives on (core's `Did`),
        // as JavaScript's callback throws through the method. Its reach is its own trigger.
        frame.reach = Some(Val::In(TRIGGER.into()));
        frame.written_at = Some(span);
        for p in params {
            self.check_port_name(p)?;
            if frame.env.insert(p.text.clone(), Val::In(p.text.clone())).is_some() {
                return err(p.span, format!("the parameter \"{}\" is declared twice", p.text));
            }
        }
        self.frames.push(frame);
        let result = self.expr(body);
        let mut v = match result {
            Ok(v) => self.whole(v, body.span),
            Err(e) => Err(e),
        };
        // A parameter the body doesn't use (`(_, i) => i`) is held by a node nothing reads, as a
        // composite's input feeds one inner port: the evaluator never runs it. Two are held by
        // one `list`, as two holders alike couldn't be told apart.
        if v.is_ok() {
            let unused: Vec<Val> = params.iter().filter(|p| !self.cur().wiring_in.iter().any(|(port, _, _)| *port == p.text)).map(|p| Val::In(p.text.clone())).collect();
            let held = match unused.as_slice() {
                [] => Ok(()),
                [one] => self.node_with(UNUSED, &[], &[("value", one.clone())], span).map(drop),
                many => {
                    let ports = Self::variadic_ports(&[WPort::new("a", WType::Any), WPort::new("b", WType::Any)], many.len());
                    let inputs: Vec<(&str, Val)> = ports.iter().map(String::as_str).zip(many.iter().cloned()).collect();
                    self.node_with("list", &[], &inputs, span).map(drop)
                }
            };
            if let Err(e) = held {
                v = Err(e);
            }
        }
        // What it does is tied to its own trigger, which its list method passes it.
        if v.is_ok()
            && let Err(e) = self.tie_own(span)
        {
            v = Err(e);
        }
        let mut failure: Option<Val> = None;
        if v.is_ok() {
            match self.uncaught_failure(span) {
                Ok(f) => failure = f,
                Err(e) => v = Err(e),
            }
        }
        let frame = self.end_frame().expect("the function's frame");
        let v = v?;
        let Val::Out { id, outputs, port, .. } = &v else {
            return err(body.span, "a function's body can't be a parameter passed straight through: put a node between");
        };
        // A write, a send or a log answers nothing (`undefined` in JavaScript); the flow has no
        // such value to give for the item, so its answer read as a value (the function's, or kept
        // in a list, a text or a branch of it) is refused rather than answered otherwise.
        if outputs.get(*port).is_some_and(|o| o.ty == WType::Effect) || self.b.reads_an_effect() {
            return err(body.span, "a write, a send or a log answers nothing a list can keep: put it in a function of the flow's, as a statement of its own, and return a value");
        }
        let output = outputs.get(*port).map(|o| o.name.clone()).unwrap_or_else(|| "out".into());
        let FrameKind::Lambda { captures } = &frame.kind else { unreachable!() };
        // By name, not by first use, so the function's inputs are the same however its body is
        // written, and `fmt` can print the captures back as the names they are.
        let mut captures = captures.clone();
        captures.sort_by(|a, b| a.0.cmp(&b.0));
        // A parameter the body doesn't use is an input left unwired: `(_, i) => i`.
        let trigger = frame.wiring_in.iter().any(|(port, _, _)| port == TRIGGER);
        let mut inputs: Vec<HolonPort> =
            params.iter().map(|p| p.text.clone()).chain(captures.iter().map(|(n, _)| n.clone())).map(|name| HolonPort { name, unit: None }).collect();
        let takes = inputs.len();
        if trigger {
            inputs.push(HolonPort { name: TRIGGER.into(), unit: None });
        }
        let mut wiring_in = frame.wiring_in;
        wiring_in.sort_by_key(|(port, _, _)| inputs.iter().position(|p| p.name == *port));
        let mut outputs = vec![HolonPort { name: "out".into(), unit: None }];
        let mut wiring_out = vec![(id.clone(), output.clone(), "out".to_string())];
        self.handed_effects((id, &output), &mut outputs, &mut wiring_out);
        let effects = outputs.len() > 1;
        let fails = failure.is_some();
        if let Some(Val::Out { id, outputs: outs, port, .. }) = &failure {
            let output = outs.get(*port).map(|o| o.name.clone()).unwrap_or_else(|| "out".into());
            wiring_out.push((id.clone(), output, FAILED.into()));
            outputs.push(HolonPort { name: FAILED.into(), unit: None });
        }
        let h = self.b.end_holon_exact(&name, &inputs, &outputs, &wiring_in, &wiring_out).or_else(|e| err(span, e))?;
        Ok(Applied { hash: h.hash, takes, captured: captures.into_iter().map(|(_, v)| v).collect(), trigger, effects, fails })
    }

    // ── expressions ──────────────────────────────────────────────────────────────────────────

    /// `e` lowered ([`Self::lowered`]); where a caller watches it, what it was lowered to is noted.
    fn expr(&mut self, e: &'a Expr) -> R<Val> {
        // The top of a chain of reads and methods (`a?.b.c`, not its `a?.b`): what follows a `?.`
        // in it is reached only where what the `?.` reads is there (`taken_there`). A chain in
        // parentheses is one of its own, `(a?.b).c`'s `.c` read wherever the line is.
        let object = std::mem::take(&mut self.frame().as_object);
        let top = !object && matches!(e.kind, ExprKind::Field { .. } | ExprKind::Index { .. } | ExprKind::TextOrList { .. } | ExprKind::Called { .. });
        let outer = top.then(|| self.frame().shorts.replace(Vec::new()));
        let v = self.lowered(e);
        if let Some(outer) = outer {
            let opened = std::mem::replace(&mut self.frame().shorts, outer).unwrap_or_default();
            for (since, a) in opened.into_iter().rev() {
                self.frame().branches -= 1;
                if v.is_ok() {
                    self.taken_there(since, &a, e.span)?;
                }
            }
        }
        let v = v?;
        if !self.watch.by_span.is_empty()
            && let Some(is) = self.watch.by_span.get(&span_key(e.span))
            && let Val::Out { id, port, .. } = &v
        {
            for &i in is {
                if self.watch.exprs[i] == *e && !self.watch.found[i].contains(&(id.clone(), *port)) {
                    self.watch.found[i].push((id.clone(), *port));
                }
            }
        }
        Ok(v)
    }

    fn lowered(&mut self, e: &'a Expr) -> R<Val> {
        match &e.kind {
            ExprKind::Number { text, .. } => self.node("const", &[("value".into(), text.clone()), ("type".into(), "Number".into())], e.span),
            ExprKind::Duration { seconds, .. } => self.node("const", &[("value".into(), number_text(*seconds)), ("type".into(), "Number".into())], e.span),
            ExprKind::Text(s) => self.node("const", &[("value".into(), s.clone()), ("type".into(), "Text".into())], e.span),
            ExprKind::Bool(b) => self.node("const", &[("value".into(), b.to_string()), ("type".into(), "Boolean".into())], e.span),
            ExprKind::Interpolated(parts) => {
                let mut vals = Vec::new();
                for p in parts {
                    vals.push(match p {
                        Part::Text(s) => self.node("const", &[("value".into(), s.clone()), ("type".into(), "Text".into())], e.span)?,
                        Part::Expr(x) => {
                            let v = self.expr(x)?;
                            self.node_with("as_text", &[], &[("value", v)], x.span)?
                        }
                    });
                }
                if vals.len() == 1 {
                    return Ok(vals.pop().unwrap());
                }
                let ports = Self::variadic_ports(&[WPort::new("a", WType::Text), WPort::new("b", WType::Text)], vals.len());
                let inputs: Vec<(&str, Val)> = ports.iter().map(String::as_str).zip(vals).collect();
                self.node_with("concat", &[], &inputs, e.span)
            }
            ExprKind::Name(n) => self.name(n, e.span),
            ExprKind::Caught { tried } => self.caught(*tried, e.span),
            ExprKind::Secret(n) if !self.secrets.contains(n) => err(e.span, format!("\"{n}\" isn't a secret this flow imports: import key from \"secret:{n}\"")),
            ExprKind::Secret(n) => self.node("secret", &[("name".into(), n.clone())], e.span),
            ExprKind::State(k) => {
                self.check_state(k, e.span)?;
                self.node("store_read", &[("key".into(), k.clone())], e.span)
            }
            // In an `every` block, `now` is the time of its tick.
            ExprKind::Noun(Noun::Now) if let FrameKind::Every { tick } = &self.cur().kind => Ok(self.out(&tick.clone())),
            ExprKind::Noun(n) => self.node(
                match n {
                    Noun::Now => "clock",
                    Noun::Random => "random",
                    Noun::RandomBytes => "random_bytes",
                },
                &[],
                e.span,
            ),
            ExprKind::Call { callee, args } => self.call(callee, args, e.span),
            ExprKind::Leaf { leaf, params, args, number } => self.leaf_form(leaf, params, args, *number, e.span),
            ExprKind::TextOrList { subject, method, args } => self.text_or_list(subject, method, args, e.span),
            ExprKind::Method { receiver, method, args } => self.method(receiver, method, args, e.span),
            ExprKind::Called { base, method, optional, built, call } => self.called(base, method, *optional, *built, call),
            ExprKind::Receiver => match self.receivers.last() {
                Some(v) => Ok(v.clone()),
                None => err(e.span, "what a method is called on is read in its call"),
            },
            ExprKind::Field { base, name, optional } => {
                self.frame().as_object = true;
                let v = self.expr(base)?;
                // One output of a multi-output node, selected by name; from then on the value
                // is that one output, so a further `.name` is a field.
                if let Val::Out { id, outputs, explicit: false, .. } = &v
                    && outputs.len() > 1
                    && let Some(k) = outputs.iter().position(|p| p.name == name.text)
                {
                    self.picked += 1;
                    return Ok(Val::Out { id: id.clone(), outputs: outputs.clone(), port: k, explicit: true });
                }
                let there = self.always_there(&v);
                let mut params = vec![("name".into(), name.text.clone())];
                params.extend(missing(*optional || there));
                let read = self.node_with("field", &params, &[("record", v.clone())], e.span)?;
                if *optional && !there {
                    self.short(v);
                }
                Ok(read)
            }
            ExprKind::Index { base, key, optional } => {
                if let ExprKind::Name(c) = &base.kind
                    && let Some(store) = self.store(c)
                {
                    let k = self.expr(key)?;
                    let k = self.key_text(k, key.span)?;
                    return self.node_with(store.get, &[(store.param.into(), c.clone())], &[(store.key, k)], e.span);
                }
                self.frame().as_object = true;
                let r = self.expr(base)?;
                let k = self.expr(key)?;
                let there = self.always_there(&r);
                let read = self.index(r.clone(), k, key.span, e.span, *optional)?;
                if *optional && !there {
                    self.short(r);
                }
                Ok(read)
            }
            ExprKind::Record { spread, fields } => {
                let mut acc = match spread {
                    Some(s) => self.expr(s)?,
                    None => self.node("record", &[], e.span)?,
                };
                for (k, v) in fields {
                    let val = self.expr(v)?;
                    acc = self.node_with("with_field", &[("name".into(), k.text.clone())], &[("record", acc), ("value", val)], k.span.to(v.span))?;
                }
                Ok(acc)
            }
            ExprKind::List(items) => {
                let items: Vec<&Expr> = items.iter().collect();
                self.list_of(&items, e.span)
            }
            ExprKind::Not(x) => {
                let v = self.expr(x)?;
                self.node_with("not", &[], &[("v", v)], e.span)
            }
            ExprKind::Truthy(x) => {
                let v = self.expr(x)?;
                if self.boolean(&v) {
                    return Ok(v);
                }
                self.node_with("is_truthy", &[], &[("value", v)], e.span)
            }
            ExprKind::Binary { op, lhs, rhs } => self.binary(*op, lhs, rhs, e.span),
            // `c ? a : b` is `guard(c, a) ?? guard(!(c ?? false), b)`: each branch guarded by its
            // side of `c`, so a chosen `a` that is absent makes the choice absent, as JavaScript's
            // `undefined`, instead of falling to `b`; and `c` absent takes the else, as `if` does.
            ExprKind::If { cond, then, els } => {
                let c = self.expr(cond)?;
                let since = self.cur().branch_fns.len();
                let t = self.branch(then)?;
                self.taken_when(since, &c, then.span)?;
                let guarded = self.node_with("guard", &[], &[("cond", c.clone()), ("value", t)], e.span)?;
                let Some(b) = els else { return Ok(guarded) };
                let held = self.node_with("default", &[("value".into(), "false".into()), ("type".into(), "Boolean".into())], &[("value", c)], cond.span)?;
                let otherwise = self.node_with("not", &[], &[("v", held)], cond.span)?;
                let since = self.cur().branch_fns.len();
                let v = self.branch(b)?;
                self.taken_when(since, &otherwise, b.span)?;
                let taken = self.node_with("guard", &[], &[("cond", otherwise), ("value", v)], b.span)?;
                self.node_with("coalesce", &[], &[("a", guarded), ("b", taken)], e.span)
            }
            ExprKind::Match { subject, arms, els, .. } => self.match_expr(subject, arms, els.as_deref(), e.span),
            ExprKind::Await { name, expires, approval, shows } => {
                if self.socket {
                    return err(e.span, SOCKET_WAITS);
                }
                if matches!(self.cur().kind, FrameKind::Route { .. }) {
                    return err(e.span, ROUTE_WAITS);
                }
                if let Some(key) = &self.never_keeps {
                    return err(e.span, crate::flow::never_keep_waits(key));
                }
                let asks = approval.as_ref().map(|s| s.text());
                match self.waits.get(&name.text) {
                    Some(was) if *was != asks => return err(e.span, holon_core::approval::apart(&name.text, was.as_deref(), asks.as_deref())),
                    Some(_) => {}
                    None => {
                        self.waits.insert(name.text.clone(), asks);
                    }
                }
                let mut params = vec![("name".to_string(), name.text.clone())];
                if let Some(x) = expires {
                    params.push(("expires".into(), self.literal_text(x)?));
                }
                match approval {
                    Some(steps) => {
                        params.push(("steps".into(), steps.text()));
                        match shows {
                            // What those who decide it see of the run: its `shows` port.
                            Some(shows) => {
                                let shown = self.expr(shows)?;
                                self.node_with("approval", &params, &[("shows", shown)], e.span)
                            }
                            None => self.node("approval", &params, e.span),
                        }
                    }
                    None => self.node("await", &params, e.span),
                }
            }
            ExprKind::Lambda { .. } => err(e.span, "an arrow function goes to a list's method that takes one: xs.map((x) => …)"),
            ExprKind::Paren(inner) => self.expr(inner),
        }
    }

    /// A bare name: a binding, a top-level constant, or a mistake named precisely.
    fn name(&mut self, n: &str, span: Span) -> R<Val> {
        if let Some(v) = self.cur().env.get(n) {
            return Ok(v.clone());
        }
        if let Some(c) = self.consts.get(n).copied() {
            return self.expr(c);
        }
        // A name a function uses from around it: looked up there, and taken in as an input.
        if matches!(self.cur().kind, FrameKind::Lambda { .. }) {
            let inner = self.end_frame().expect("the function's frame");
            let outside = self.name(n, span);
            let ty = outside.as_ref().ok().and_then(|v| self.typed(v)).cloned();
            self.frames.push(inner);
            let v = outside?;
            let FrameKind::Lambda { captures } = &mut self.frame().kind else { unreachable!() };
            captures.push((n.to_string(), v));
            self.frame().env.insert(n.to_string(), Val::In(n.to_string()));
            if let Some(t) = ty {
                self.frame().types.insert(n.to_string(), t);
            }
            return Ok(Val::In(n.to_string()));
        }
        if self.is_def(n) {
            return err(span, format!("\"{n}\" is a function: call it, {n}(…)"));
        }
        if let Some(s) = self.store(n) {
            return err(span, format!("\"{n}\" is a {}: read it as {n}[{}] or {n}.list(…)", s.kind, s.key));
        }
        if self.databases.contains(n) {
            return err(span, format!("\"{n}\" is a database: read it as {n}.query(\"select …\") or {n}.one(…)"));
        }
        if self.channels.contains(n) {
            return err(span, format!("\"{n}\" is a channel: send on it with {n}.send(…); a route answers with it, return {n}.subscribe()"));
        }
        if self.mails.contains(n) {
            return err(span, format!("\"{n}\" is a mail: send through it with {n}.send({{ to: \"…\", subject: \"…\", text: \"…\" }})"));
        }
        if self.feeds.contains(n) {
            return err(span, format!("\"{n}\" is a feed: listen to it with on.feed({n}, (e) => {{ … }})"));
        }
        if self.queues.contains(n) {
            return err(span, format!("\"{n}\" is a queue: send to it with {n}.send({{ data }}), or listen to it with on.queue({n}, (m) => {{ … }})"));
        }
        if self.calls.contains_key(n) {
            return err(span, format!("\"{n}\" is a flow: import the action you call, import {{ charge }} from \"flow:{n}\""));
        }
        if interface_of(alias(n)).is_some() || templates::is_template(n) {
            return err(span, format!("\"{n}\" is a leaf: call it, {n}(…)"));
        }
        err(span, format!("unknown name \"{n}\""))
    }

    /// Whether `v` is a file's handle: one read here (`file_handle`), or a file handler's file (its
    /// `on_file` node).
    fn is_handle(&self, v: &Val) -> bool {
        matches!(v, Val::Out { id, .. } if self.arrivals.contains(id) || self.b.data(id).is_some_and(|d| d.name == "file_handle" || d.name == "file_arrival"))
    }

    fn binary(&mut self, op: BinOp, lhs: &'a Expr, rhs: &'a Expr, span: Span) -> R<Val> {
        match op {
            BinOp::When => {
                // The test first, as JavaScript reads `if (c) …` before what it decides: a step
                // that can fail in the test is on the line's chain before the value's, which the
                // test holds (stage 3: lowered after the value, a read in the test of `if
                // (req.json.keep) notes[k] = req.json.text` was tied past the value's read, which
                // waits on the test: a loop).
                let c = self.expr(rhs)?;
                let since = self.cur().branch_fns.len();
                let v = self.branch(lhs)?;
                self.taken_when(since, &c, span)?;
                self.node_with("guard", &[], &[("cond", c), ("value", v)], span)
            }
            // `a ?? b` reads `a` through `drop_null`, so `b` stands in where `a` is absent or null,
            // as in JavaScript, and what `b` does is reached there too (`taken_without`); a step
            // that gives no null (`WType::never_null`) is read as it is. The reader's own default
            // (`Fallback`) keeps a null as the value it is.
            BinOp::Coalesce => {
                let a = self.expr(lhs)?;
                let a = match &a {
                    Val::Out { outputs, port, .. } if outputs.get(*port).is_some_and(|p| p.ty.never_null()) => a,
                    _ => self.node_with("drop_null", &[], &[("value", a)], span)?,
                };
                self.fallback(a, rhs, span)
            }
            BinOp::Fallback => {
                let a = self.expr(lhs)?;
                self.fallback(a, rhs, span)
            }
            // `===` as JavaScript's where one side is missing (false), and a failure where both
            // are: `strict_equals` (stage 3, steps 2 and 5).
            BinOp::Eq => {
                let a = self.expr(lhs)?;
                let b = self.expr(rhs)?;
                self.strict_equals(a, b, span)
            }
            BinOp::Ne => {
                let a = self.expr(lhs)?;
                let b = self.expr(rhs)?;
                let eq = self.strict_equals(a, b, span)?;
                self.node_with("not", &[], &[("v", eq)], span)
            }
            BinOp::Same => {
                let a = self.expr(lhs)?;
                let b = self.expr(rhs)?;
                self.node_with("equals", &[], &[("a", a), ("b", b)], span)
            }
            BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                let a = self.expr(lhs)?;
                let b = self.expr(rhs)?;
                if let Some(leaf) = self.decimal_leaf(&a).or_else(|| self.decimal_leaf(&b)) {
                    return err(
                        span,
                        format!("{leaf}(…) is a decimal written as text, so {op} would compare it letter by letter (\"10.00\" < \"9.00\"): decimal_compare(a, b) {op} 0 compares two by value", op = op.text()),
                    );
                }
                self.node_with("compare", &[("op".into(), op.text().into())], &[("a", a), ("b", b)], span)
            }
            BinOp::Sub | BinOp::Div => {
                let a = self.expr(lhs)?;
                let b = self.expr(rhs)?;
                self.node_with(if op == BinOp::Sub { "subtract" } else { "divide" }, &[], &[("a", a), ("b", b)], span)
            }
            BinOp::Add | BinOp::Mul | BinOp::And | BinOp::Or => {
                // A chain of the same operator is one variadic node; parentheses break the chain.
                let mut operands: Vec<&'a Expr> = Vec::new();
                fn gather<'b>(e: &'b Expr, op: BinOp, out: &mut Vec<&'b Expr>) {
                    match &e.kind {
                        ExprKind::Binary { op: o, lhs, rhs } if *o == op => {
                            gather(lhs, op, out);
                            gather(rhs, op, out);
                        }
                        _ => out.push(e),
                    }
                }
                gather(lhs, op, &mut operands);
                gather(rhs, op, &mut operands);
                let leaf = match op {
                    BinOp::Add => "add",
                    BinOp::Mul => "multiply",
                    BinOp::And => "and",
                    _ => "or",
                };
                let mut vals = Vec::new();
                for (i, o) in operands.iter().enumerate() {
                    if i == 0 || !matches!(op, BinOp::And | BinOp::Or) {
                        vals.push(self.expr(o)?);
                        continue;
                    }
                    // `&&` and `||` read their operands in order and stop at the one that decides
                    // (core's `choose`): each after the first is a branch, run only while those
                    // before it are all true (`&&`) or all false (`||`).
                    let since = self.cur().branch_fns.len();
                    let v = self.branch(o)?;
                    if self.cur().branch_fns.len() > since {
                        let before = if i == 1 {
                            vals[0].clone()
                        } else {
                            let ports = Self::variadic_ports(&[WPort::new("a", WType::Any), WPort::new("b", WType::Any)], i);
                            let inputs: Vec<(&str, Val)> = ports.iter().map(String::as_str).zip(vals.iter().cloned()).collect();
                            self.node_with(leaf, &[], &inputs, o.span)?
                        };
                        // Whether the run goes on to the operand is the truth of those before it,
                        // as JavaScript reads it: what the printer writes back for the tie (a
                        // guard of a true or false) then reads as the same steps. Those before it
                        // with no value count as false, as `undefined` does: `||` goes on, `&&`
                        // doesn't (stage 3, "As JavaScript").
                        let before = if self.boolean(&before) { before } else { self.node_with("is_truthy", &[], &[("value", before)], o.span)? };
                        let reached = if op == BinOp::And {
                            before
                        } else {
                            let held = self.node_with("default", &[("value".into(), "false".into()), ("type".into(), "Boolean".into())], &[("value", before)], o.span)?;
                            self.node_with("not", &[], &[("v", held)], o.span)?
                        };
                        self.taken_when(since, &reached, o.span)?;
                    }
                    vals.push(v);
                }
                if leaf == "add"
                    && let Some(d) = vals.iter().find_map(|v| self.decimal_leaf(v))
                {
                    return err(span, format!("{d}(…) is a decimal written as text, so + would join the texts: decimal_add(a, b) adds decimals exactly"));
                }
                let first_ty = if leaf == "and" || leaf == "or" { WType::Any } else { WType::Number };
                let ports = Self::variadic_ports(&[WPort::new("a", first_ty.clone()), WPort::new("b", first_ty)], vals.len());
                let inputs: Vec<(&str, Val)> = ports.iter().map(String::as_str).zip(vals).collect();
                self.node_with(leaf, &[], &inputs, span)
            }
        }
    }

    /// `match` (docs/L4s/match-L4.md §4): each arm's value guarded by its patterns matching the
    /// subject, the arms chained by `coalesce`, and the `else` guarded by none of them matching,
    /// so a chosen arm that is absent makes the match absent instead of falling through.
    fn match_expr(&mut self, subject: &'a Expr, arms: &'a [Arm], els: Option<&'a Expr>, span: Span) -> R<Val> {
        let mut seen: Vec<Pattern> = Vec::new();
        for p in arms.iter().flat_map(|a| &a.patterns) {
            let Some(key) = pattern(p) else {
                return err(p.span, "a pattern is a literal (a number, a text, true or false); to test a condition, use `if`");
            };
            if seen.contains(&key) {
                return err(p.span, format!("{} is a case twice; the second could never be chosen", key.text()));
            }
            seen.push(key);
        }
        let s = self.expr(subject)?;
        let mut matched = Vec::new();
        let mut chain: Option<Val> = None;
        for arm in arms {
            let mut eqs = Vec::new();
            for p in &arm.patterns {
                let c = self.expr(p)?;
                // A case is the subject `===` its pattern, as JavaScript's switch compares: a
                // missing subject matches none, and the default is taken. The pattern is a
                // literal, so the case never fails ([`Self::strict_equals`]).
                eqs.push(self.strict_equals(s.clone(), c, p.span)?);
            }
            let m = self.any_of(eqs, span)?;
            let since = self.cur().branch_fns.len();
            let v = self.branch(&arm.value)?;
            self.taken_when(since, &m, arm.value.span)?;
            let at = arm.patterns[0].span.to(arm.value.span);
            let guarded = self.node_with("guard", &[], &[("cond", m.clone()), ("value", v)], at)?;
            matched.push(m);
            chain = Some(match chain {
                None => guarded,
                Some(prev) => self.node_with("coalesce", &[], &[("a", prev), ("b", guarded)], span)?,
            });
        }
        let mut chain = chain.expect("the parser refuses a match without an arm");
        if let Some(e) = els {
            let any = self.any_of(matched, span)?;
            let none = self.node_with("not", &[], &[("v", any)], span)?;
            let since = self.cur().branch_fns.len();
            let v = self.branch(e)?;
            self.taken_when(since, &none, e.span)?;
            let guarded = self.node_with("guard", &[], &[("cond", none), ("value", v)], e.span)?;
            chain = self.node_with("coalesce", &[], &[("a", chain), ("b", guarded)], span)?;
        }
        Ok(chain)
    }

    /// One condition true when any of `conds` is: the condition itself, or their `or`.
    fn any_of(&mut self, mut conds: Vec<Val>, span: Span) -> R<Val> {
        if conds.len() == 1 {
            return Ok(conds.pop().expect("one"));
        }
        let ports = Self::variadic_ports(&[WPort::new("a", WType::Boolean), WPort::new("b", WType::Boolean)], conds.len());
        let inputs: Vec<(&str, Val)> = ports.iter().map(String::as_str).zip(conds).collect();
        self.node_with("or", &[], &inputs, span)
    }

    /// `a ?? b`: `default` with a frozen literal, `coalesce` with a value from a wire.
    fn fallback(&mut self, a: Val, b: &'a Expr, span: Span) -> R<Val> {
        if let Some((ty, value)) = literal_param(b) {
            return self.node_with("default", &[("value".into(), value), ("type".into(), ty.into())], &[("value", a)], span);
        }
        // A left side that failed gives nothing too, but ends the line before the right side
        // runs, as a throw does in JavaScript: `await pay(x) ?? await pay(y)` makes no second
        // call where the first failed. What the right side does is chained past the left's
        // failure as the next line's would be (2f, where an awaited action is the first such
        // left side that does something).
        // Past every step of the left side that can fail, in the order it makes them: a read
        // inside it (`await api.put(…, { file: files.file(…) }) ?? …`, S2 4) as well as the call
        // that gives its value. Past the call alone, the right side's read ran whether or not the
        // left's read failed, which no text says.
        let left: Vec<String> = match &a {
            Val::Out { id, .. } => {
                let mut up: HashSet<String> = HashSet::new();
                let mut todo = vec![id.clone()];
                while let Some(at) = todo.pop() {
                    if !up.insert(at.clone()) {
                        continue;
                    }
                    let inputs: Vec<String> = self.b.data(&at).map(|d| d.inputs.iter().map(|p| p.name.clone()).collect()).unwrap_or_default();
                    for input in inputs.iter().filter(|i| *i != TRIGGER) {
                        if let Some((from, _)) = self.b.source(&at, input) {
                            todo.push(from.to_string());
                        }
                    }
                }
                self.cur().created.iter().filter(|c| up.contains(*c) && self.uncaught_step(c)).cloned().collect()
            }
            _ => Vec::new(),
        };
        let since = self.cur().branch_fns.len();
        let made = self.cur().created.len();
        let v = self.branch(b)?;
        if !left.is_empty() {
            // Each past the right side's own steps that can fail to its left as well, as a line's
            // doing is past its own (`stmt`): `?? await api.put(…, { file: files.file(…) })`'s
            // request is made only where its read didn't fail. Named by the steps: the line puts
            // them on the chain in its order (`stmt`, an `if`'s test first), and each is tied
            // where they stand (`tie`).
            let right: Vec<String> = self.cur().created[made..].iter().filter(|c| self.uncaught_step(c)).cloned().collect();
            let placed: Vec<String> = self.cur().branch_fns[since..].to_vec();
            let at = |cur: &Frame, id: &str| cur.created.iter().position(|c| c == id).unwrap_or(usize::MAX);
            for id in placed {
                let mut steps = left.clone();
                steps.extend(right.iter().filter(|r| at(self.cur(), r) < at(self.cur(), &id)).cloned());
                self.frame().past_failure.insert(id, steps);
            }
        }
        self.taken_without(since, &a, b.span)?;
        self.node_with("coalesce", &[], &[("a", a), ("b", v)], span)
    }

    /// A param's frozen text from an expression: a literal, a duration (in seconds), or a word.
    /// The recipients a mail's text names, its `to` param and so its grant: each `to` and `cc`
    /// written as text in quotes in the record the call writes, or `*` when one is computed (from
    /// a request, a database) or the message is made elsewhere (mail.rs).
    fn mail_recipients(&self, mail: &str, args: &[Arg], span: Span) -> R<String> {
        let message = match args {
            [only] if only.name.is_none() => &only.value,
            _ => return err(span, format!("{mail}.send takes one message: {mail}.send({{ to: \"…\", subject: \"…\", text: \"…\" }})")),
        };
        let ExprKind::Record { spread: None, fields } = &message.kind else { return Ok("*".into()) };
        if let Some((k, _)) = fields.iter().find(|(k, _)| !holon_core::mail::FIELDS.contains(&k.text.as_str())) {
            return err(k.span, format!("a mail has no \"{}\": to, cc, subject, text, html and attachments", k.text));
        }
        if let Some(needed) = ["to", "subject", "text"].into_iter().find(|n| !fields.iter().any(|(k, _)| k.text == *n)) {
            return err(message.span, format!("a mail needs its {needed}: {mail}.send({{ to: \"…\", subject: \"…\", text: \"…\" }})"));
        }
        let mut named = Vec::new();
        for (_, e) in fields.iter().filter(|(k, _)| k.text == "to" || k.text == "cc") {
            let each: Vec<&Expr> = if let ExprKind::List(xs) = &e.kind { xs.iter().collect() } else { vec![e] };
            for x in each {
                let ExprKind::Text(a) = &x.kind else { return Ok("*".into()) };
                if !holon_core::mail::is_address(a.trim()) {
                    return err(x.span, format!("\"{a}\" isn't an address a mail goes to: name@example.com"));
                }
                named.push(a.trim().to_string());
            }
        }
        match holon_core::mail::recipients(&named.join(",")) {
            Some(to) => Ok(to.join(",")),
            None => err(message.span, format!("a mail goes to one recipient at least, and {} at most", holon_core::mail::MAX_RECIPIENTS)),
        }
    }

    /// `payouts.send({ data, group })`: one message, its data and, for a FIFO queue, its group. A
    /// record written out is checked here; a computed one when it is sent.
    fn queue_message(&self, queue: &str, args: &[Arg], span: Span) -> R<()> {
        let message = match args {
            [only] if only.name.is_none() => &only.value,
            _ => return err(span, format!("{queue}.send takes one message: {queue}.send({{ data: … }})")),
        };
        let ExprKind::Record { spread: None, fields } = &message.kind else { return Ok(()) };
        if let Some((k, _)) = fields.iter().find(|(k, _)| !matches!(k.text.as_str(), "data" | "group")) {
            return err(k.span, format!("a queue's message has no \"{}\": data, and group for a FIFO queue", k.text));
        }
        if !fields.iter().any(|(k, _)| k.text == "data") {
            return err(message.span, format!("a queue's message needs its data: {queue}.send({{ data: … }})"));
        }
        Ok(())
    }

    fn literal_text(&self, e: &Expr) -> R<String> {
        match &e.kind {
            ExprKind::Number { text, .. } => Ok(text.clone()),
            ExprKind::Duration { seconds, .. } => Ok(number_text(*seconds)),
            ExprKind::Text(s) => Ok(s.clone()),
            ExprKind::Bool(b) => Ok(b.to_string()),
            ExprKind::Name(n) => Ok(n.clone()),
            _ => err(e.span, "a param is a fixed value: a number, a duration, text in quotes, true or false, or a word"),
        }
    }

    fn call(&mut self, callee: &Name, args: &'a [Arg], span: Span) -> R<Val> {
        let name = alias(&callee.text);
        if self.is_def(&callee.text) {
            return self.place(callee, args, span);
        }
        if self.cur().env.contains_key(&callee.text) {
            return err(callee.span, format!("\"{}\" is a value, not something to call", callee.text));
        }
        if name == "start" {
            return self.start(args, span);
        }
        // A token resumes the run that hands it out where it waits, and a route never waits.
        if name == "resume_token" && self.socket {
            return err(callee.span, SOCKET_WAITS);
        }
        if name == "resume_token" && matches!(self.cur().kind, FrameKind::Route { .. }) {
            return err(callee.span, ROUTE_WAITS);
        }
        if templates::is_template(name) {
            return match name {
                "request" => err(callee.span, "a route's handler takes its request: route.get(\"/path\", (req) => …)"),
                "respond" => err(callee.span, "respond is a route's answer: return respond(body, { headers })"),
                _ => {
                    let params = templates::defaults(name).expect("a template");
                    let iface = templates::interface(name, &params).expect("a template");
                    self.unit_call(name, &iface.inputs, &params, &[], args, span)
                }
            };
        }
        let Some(unit) = interface_of(name) else {
            return err(callee.span, format!("unknown name \"{}\"", callee.text));
        };
        let inputs: Vec<WPort> = unit.inputs.iter().map(WPort::from_core).collect();
        let params: Vec<WParam> = unit.params.iter().map(WParam::from_core).collect();
        self.unit_call(name, &inputs, &params, &[], args, span)
    }

    /// A leaf the reader placed for a JavaScript form, with its params. `toString()` is a text's
    /// and a list's method as well as a number's, so it is `number_format` on a value known to be
    /// a number (one from a node whose output is a `Number`), and `as_text`, as `String(x)`
    /// writes it, on anything else.
    fn leaf_form(&mut self, leaf: &Name, params: &[(String, String)], args: &'a [Arg], number: bool, span: Span) -> R<Val> {
        let unit = interface_of(&leaf.text).expect("a genesis leaf");
        let inputs: Vec<WPort> = unit.inputs.iter().map(WPort::from_core).collect();
        if number && let [subject] = args {
            let v = self.expr(&subject.value)?;
            if self.typed(&v).is_some_and(|t| *t == WType::Number) {
                return self.node_with(&leaf.text, params, &[(inputs[0].name.as_str(), v)], span);
            }
            return self.node_with("as_text", &[], &[("value", v)], span);
        }
        let defaults: Vec<WParam> = unit.params.iter().map(WParam::from_core).collect();
        self.unit_call(&leaf.text, &inputs, &defaults, params, args, span)
    }

    /// Whether `v` is known to be a Boolean: its node gives one, or chooses among Booleans (`a ??
    /// b`, `c ? a : b`, the left of `??` read through `drop_null`, `a && b` and `a || b`, which
    /// give the side that decides), so a condition reads it as it is, without `is_truthy`.
    fn boolean(&self, v: &Val) -> bool {
        if self.typed(v) == Some(&WType::Boolean) {
            return true;
        }
        let Val::Out { id, .. } = v else { return false };
        let Some(d) = self.b.data(id) else { return false };
        let sides: Vec<&str>;
        let chosen: &[&str] = match d.name.as_str() {
            "coalesce" => &["a", "b"],
            "guard" | "drop_null" => &["value"],
            "select" => &["if_true", "if_false"],
            "and" | "or" => {
                sides = d.inputs.iter().map(|p| p.name.as_str()).filter(|p| *p != TRIGGER).collect();
                &sides
            }
            _ => return false,
        };
        chosen.iter().all(|port| {
            self.b.source(id, port).is_some_and(|(from, output)| {
                let outputs = self.b.data(from).map(|d| d.outputs.clone()).unwrap_or_default();
                let port = outputs.iter().position(|p| p.name == output).unwrap_or(0);
                self.boolean(&Val::Out { id: from.to_string(), outputs, port, explicit: false })
            })
        })
    }

    /// `x.length` and `x.concat(…)`, which a text and a list both have and different leaves do,
    /// picked by the type of the node that made `x`. On a `Text`: `text_length`, and `concat` of
    /// it and each argument as `String(x)` writes it. On a `List`: `length`. A `concat` on
    /// anything but a text is a list's: `extend` for a list written as one, `append` for a literal
    /// that isn't one, and refused for anything else, which could be either. A `.length` on a
    /// value of no known type is refused, naming the two leaves.
    fn text_or_list(&mut self, subject: &'a Expr, method: &Name, args: &'a [Arg], span: Span) -> R<Val> {
        self.frame().as_object = true;
        let v = self.expr(subject)?;
        let ty = self.typed(&v).cloned();
        if method.text == "length" {
            // One output of several, named `length`, as `.name` picks one.
            if let Val::Out { id, outputs, explicit: false, .. } = &v
                && outputs.len() > 1
                && let Some(k) = outputs.iter().position(|p| p.name == "length")
            {
                return Ok(Val::Out { id: id.clone(), outputs: outputs.clone(), port: k, explicit: true });
            }
            return match ty {
                Some(WType::Text) => self.node_with("text_length", &[], &[("s", v)], span),
                Some(WType::List(_)) => self.node_with("length", &[], &[("list", v)], span),
                Some(WType::Bytes) => self.node_with("bytes_length", &[], &[("bytes", v)], span),
                Some(WType::Record) => err(span, "a record's field named length is read r[\"length\"]"),
                _ => err(span, ".length is a text's text_length or a list's length, and this value isn't known to be either: import the one it is from \"holon\" and call it, text_length(s) or length(xs)"),
            };
        }
        if ty == Some(WType::Text) {
            let mut vals = vec![v];
            for a in args {
                let x = self.expr(&a.value)?;
                vals.push(match a.value.kind {
                    ExprKind::Text(_) | ExprKind::Interpolated(_) => x,
                    _ => self.node_with("as_text", &[], &[("value", x)], a.value.span)?,
                });
            }
            let first: Vec<WPort> = interface_of("concat").expect("a genesis leaf").inputs.iter().map(WPort::from_core).collect();
            let ports = Self::variadic_ports(&first, vals.len());
            let inputs: Vec<(&str, Val)> = ports.iter().map(String::as_str).zip(vals).collect();
            return self.node_with("concat", &[], &inputs, span);
        }
        let mut list = v;
        for a in args {
            let at = a.value.span;
            let spread = match &a.value.kind {
                ExprKind::List(_) => true,
                ExprKind::Number { .. } | ExprKind::Text(_) | ExprKind::Bool(_) | ExprKind::Interpolated(_) | ExprKind::Record { .. } => false,
                _ => return err(at, "concat spreads a list and adds anything else, and this could be either: write [...xs, ...ys] for a list, [...xs, y] for an item"),
            };
            let item = self.expr(&a.value)?;
            list = if spread { self.node_with("extend", &[], &[("list", list), ("items", item)], at)? } else { self.node_with("append", &[], &[("list", list), ("item", item)], at)? };
        }
        Ok(list)
    }

    /// `payment(x)` without `await`, the tree's `start(payment, x)`: start this flow's action
    /// `payment` with `x`, or another flow's (`start(billing.charge, x)`), and don't wait for it to
    /// end (docs/L4s/typescript-syntax-L4.md §9). It answers once the run finishes or first waits:
    /// `{answer, run}`, or `{run, waiting}` with each point it waits at and the token that resumes
    /// it there.
    fn start(&mut self, args: &'a [Arg], span: Span) -> R<Val> {
        let shape = "an action is started with what to send it: const started = payment(req.json), or charge(x) imported from another flow";
        let (Some(first), rest) = (args.first(), args.get(1..).unwrap_or_default()) else { return err(span, shape) };
        if let Some(named) = args.iter().find_map(|a| a.name.as_ref()) {
            return err(named.span, shape);
        }
        if rest.len() > 1 {
            return err(rest[1].value.span, format!("an action takes one input: {shape}"));
        }
        let (flow, action) = match &first.value.kind {
            ExprKind::Name(a) if self.actions.contains(a) => match &self.flow {
                Some(flow) => (flow.clone(), a.clone()),
                None => return err(first.value.span, "a flow that starts its own action says its name first: flow(\"approval\")"),
            },
            ExprKind::Field { base, name, .. } => match &base.kind {
                ExprKind::Name(c) if self.calls.contains_key(c) => (self.calls[c].clone(), name.text.clone()),
                _ => return err(first.value.span, shape),
            },
            ExprKind::Name(a) => return err(first.value.span, format!("\"{a}\" isn't an action of this flow: export const {a} = action((input) => …), or import {{ {a} }} from \"flow:…\" for another flow's")),
            _ => return err(first.value.span, shape),
        };
        if action.len() > 64 {
            return err(first.value.span, "an action's name is at most 64 characters");
        }
        let u = interface_of("flow_start").expect("a genesis leaf");
        let (inputs, params) = (u.inputs.iter().map(WPort::from_core).collect::<Vec<_>>(), u.params.iter().map(WParam::from_core).collect::<Vec<_>>());
        self.unit_call("flow_start", &inputs, &params, &[("flow".to_string(), flow), ("action".to_string(), action)], rest, span)
    }

    fn method(&mut self, receiver: &Name, method: &Name, args: &'a [Arg], span: Span) -> R<Val> {
        let leaf = |n: &str| {
            let u = interface_of(n).expect("a genesis leaf");
            (u.inputs.iter().map(WPort::from_core).collect::<Vec<_>>(), u.params.iter().map(WParam::from_core).collect::<Vec<_>>())
        };
        match receiver.text.as_str() {
            "http" => {
                // Inside `updates.pipe(…)`: its answer goes to the channel as it arrives.
                let pipe = self.piping.take();
                let m = method.text.to_ascii_uppercase();
                if !["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD"].contains(&m.as_str()) {
                    return err(method.span, format!("http has no \"{}\": get, post, put, patch, delete or head", method.text));
                }
                let Some(first) = args.first().filter(|a| a.name.is_none()) else {
                    return err(span, "http.… takes the host first, in quotes: it is the permission the deployment asks for");
                };
                let ExprKind::Text(host) = &first.value.kind else {
                    return err(first.value.span, "the host is written as text in quotes: it is the permission the deployment asks for, so it can't come from a wire");
                };
                // A file as the body (a handle): the host streams its bytes.
                let named = |k: &str| args.iter().find_map(|a| a.name.as_ref().filter(|n| n.text == k));
                // `stream: true`, last: the answer is forwarded to the route's caller as it arrives.
                let mut args = &args[1..];
                let mut stream = false;
                if let (Some(at), Some(c)) = (named("stream").or(named("file")), &pipe) {
                    return err(at.span, format!("a piped call sends a body and goes to its channel as it arrives: {c}.pipe(api.{}(path, {{ body }})), without {}", method.text, at.text));
                }
                if let Some(at) = named("stream") {
                    let last = args.last().expect("named is one of them");
                    if last.name.as_ref().map(|n| &n.text) != Some(&at.text) {
                        return err(at.span, "stream: comes last in the call");
                    }
                    let ExprKind::Bool(b) = last.value.kind else { return err(last.value.span, "stream: is true or false") };
                    if b && !matches!(self.cur().kind, FrameKind::Route { .. }) {
                        return err(at.span, "a streamed call is a route's: it forwards its answer to the route's caller, so call it in the route that responds with it");
                    }
                    stream = b;
                    args = &args[..args.len() - 1];
                }
                let sent = if let Some(file) = named("file") {
                    if named("body").is_some() {
                        return err(file.span, "a call sends a body or a file, not both");
                    }
                    if stream {
                        return err(file.span, "a streamed call sends a body, not a file");
                    }
                    "http_upload"
                } else if stream {
                    "http_stream"
                } else {
                    "http_request"
                };
                let sent = if pipe.is_some() { "http_stream" } else { sent };
                let (inputs, params) = leaf(sent);
                // A host written `http://` is called over plain HTTP.
                let (host, plain) = match host.strip_prefix("http://") {
                    Some(h) => (h, true),
                    None => (host.as_str(), false),
                };
                let mut preset = vec![("method".to_string(), m), ("host".to_string(), host.to_string())];
                if plain {
                    preset.push(("scheme".to_string(), "http".to_string()));
                }
                preset.extend(pipe.map(|c| ("pipe".to_string(), c)));
                self.unit_call(sent, &inputs, &params, &preset, args, span)
            }
            "stripe" => {
                if method.text != "verify" {
                    return err(method.span, format!("stripe has no \"{}\": stripe.verify(request, secret, now)", method.text));
                }
                let params = templates::defaults("stripe_verify").expect("a template");
                let iface = templates::interface("stripe_verify", &params).expect("a template");
                self.unit_call("stripe_verify", &iface.inputs, &params, &[], args, span)
            }
            // A line for the deployment's log (ts.rs `log_call`): the level is the console method, the text its one argument.
            "@log" => {
                let (inputs, params) = leaf("log");
                self.unit_call("log", &inputs, &params, &[("level".to_string(), method.text.clone())], args, span)
            }
            "state" => {
                if method.text != "set" {
                    return err(method.span, format!("state has no \"{}\": state.key to read, state.key = … or state.set(key, …) to write", method.text));
                }
                let Some(first) = args.first().filter(|a| a.name.is_none()) else {
                    return err(span, "state.set takes the key first, then the value");
                };
                let key = self.literal_text(&first.value)?;
                self.check_state(&key, first.value.span)?;
                let (inputs, params) = leaf("store_write");
                self.unit_call("store_write", &inputs, &params, &[("key".to_string(), key)], &args[1..], span)
            }
            c if self.databases.contains(c) => self.db_call(c, method, args, span),
            c if self.mails.contains(c) => match method.text.as_str() {
                "send" => {
                    let to = self.mail_recipients(c, args, span)?;
                    let (inputs, params) = leaf("mail_send");
                    self.unit_call("mail_send", &inputs, &params, &[("mail".to_string(), c.to_string()), ("to".to_string(), to)], args, span)
                }
                other => err(method.span, format!("a mail has no \"{other}\": send({{ to, subject, text }})")),
            },
            c if self.feeds.contains(c) => err(method.span, format!("a feed has no \"{}\": listen to it with on.feed({c}, (e) => {{ … }})", method.text)),
            c if self.queues.contains(c) => match method.text.as_str() {
                "send" => {
                    self.queue_message(c, args, span)?;
                    let (inputs, params) = leaf("queue_send");
                    self.unit_call("queue_send", &inputs, &params, &[("queue".to_string(), c.to_string())], args, span)
                }
                other => err(method.span, format!("a queue has no \"{other}\": send({{ data, group }}), or on.queue({c}, (m) => {{ … }}) to listen")),
            },
            c if let Some(store) = self.store(c) => {
                let folder = store.kind == "folder";
                // A route's answer that is a file of the folder: its handle, sent by the host.
                if folder && method.text == "serve" {
                    if args.len() != 1 || args[0].name.is_some() {
                        return err(span, format!("{c}.serve takes the file's name: return {c}.serve(\"index.html\")"));
                    }
                    let (inputs, params) = leaf("file_handle");
                    let handle = self.unit_call("file_handle", &inputs, &params, &[("folder".to_string(), c.to_string())], args, span)?;
                    return self.node_with("file_serve", &[("folder".to_string(), c.to_string())], &[("file", handle)], span);
                }
                let leaf_name = match method.text.as_str() {
                    "get" => store.get,
                    "put" => store.put,
                    "delete" => store.delete,
                    "list" => store.list,
                    // A file's bytes, any file; a folder's files without their bytes, and parts of them.
                    "bytes" if folder => "file_read_bytes",
                    "file" if folder => "file_handle",
                    "lines" if folder => "file_lines",
                    "slice" if folder => "file_slice",
                    "copy" if folder => "file_copy",
                    // Writes that never replace a file.
                    "create" if folder => "file_create",
                    "create_copy" if folder => "file_create_copy",
                    other if folder => {
                        return err(method.span, format!("a folder has no \"{other}\": get, bytes, put, delete, list, file, serve, lines, slice, copy, create or create_copy"));
                    }
                    other => return err(method.span, format!("a {} has no \"{other}\": get, put, delete or list", store.kind)),
                };
                let (inputs, params) = leaf(leaf_name);
                self.unit_call(leaf_name, &inputs, &params, &[(store.param.to_string(), c.to_string())], args, span)
            }
            c if self.channels.contains(c) => match method.text.as_str() {
                "send" => {
                    let (inputs, params) = leaf("channel_send");
                    self.unit_call("channel_send", &inputs, &params, &[("channel".to_string(), c.to_string())], args, span)
                }
                "subscribe" => err(span, format!("a subscription is a route's answer, or a websocket's open block's: return {c}.subscribe() from one")),
                // `updates.pipe(api.post(…))`: the call's answer, to the channel as it arrives.
                "pipe" => {
                    let call = match args {
                        [only] if only.name.is_none() => &only.value,
                        _ => return err(span, format!("{c}.pipe takes one call, whose answer it sends as it arrives: {c}.pipe(api.post(…))")),
                    };
                    if !matches!(&call.kind, ExprKind::Method { receiver, .. } if receiver.text == "http") {
                        return err(call.span, format!("only a call's answer can be piped: {c}.pipe(api.post(…))"));
                    }
                    self.piping = Some(c.to_string());
                    let piped = self.expr(call);
                    self.piping = None;
                    piped
                }
                other => err(method.span, format!("a channel has no \"{other}\": send(…), pipe(api.post(…)), or return {c}.subscribe() in a route")),
            },
            // `billing.charge(x)`: run the action `charge` of the flow `billing`, sending x.
            c if self.calls.contains_key(c) => {
                if method.text.len() > 64 {
                    return err(method.span, "an action's name is at most 64 characters");
                }
                if args.len() > 1 {
                    return err(args[1].value.span, format!("an action takes one input: {}(x), with x a record to send more", method.text));
                }
                let flow = self.calls[c].clone();
                let (inputs, params) = leaf("flow_call");
                self.unit_call("flow_call", &inputs, &params, &[("flow".to_string(), flow), ("action".to_string(), method.text.clone())], args, span)
            }
            c if ["get", "put", "delete", "list"].contains(&method.text.as_str()) => {
                err(receiver.span, format!("\"{c}\" isn't a collection this flow imports: import {c} from \"collection:{c}\""))
            }
            other => err(receiver.span, format!("\"{other}\" has no methods; write {other}.{} as a field, or call a leaf", method.text)),
        }
    }

    /// A list of values: `[]` a const, one item appended to it, more a `list`.
    fn list_of(&mut self, items: &[&'a Expr], span: Span) -> R<Val> {
        match items.len() {
            0 => self.node("const", &[("value".into(), "[]".into()), ("type".into(), "Json".into())], span),
            1 => {
                let empty = self.node("const", &[("value".into(), "[]".into()), ("type".into(), "Json".into())], span)?;
                let item = self.expr(items[0])?;
                self.node_with("append", &[], &[("list", empty), ("item", item)], span)
            }
            n => {
                let mut vals = Vec::new();
                for i in items {
                    vals.push(self.expr(i)?);
                }
                let ports = Self::variadic_ports(&[WPort::new("a", WType::Any), WPort::new("b", WType::Any)], n);
                let inputs: Vec<(&str, Val)> = ports.iter().map(String::as_str).zip(vals).collect();
                self.node_with("list", &[], &inputs, span)
            }
        }
    }

    /// `shop.query(sql, a, b)`, `shop.one(…)`, `shop.exec(…, expect: 1)`: the statement in
    /// quotes first (its tables are the permission), then the values of its `$1`, `$2`, …, one
    /// each, wired as a list.
    fn db_call(&mut self, database: &str, method: &Name, args: &'a [Arg], span: Span) -> R<Val> {
        let (leaf, write) = match method.text.as_str() {
            "query" => ("db_query", false),
            "one" => ("db_one", false),
            "exec" => ("db_exec", true),
            "find" | "find_one" | "insert" | "update" | "delete" => return self.document_call(database, method, args, span),
            other => return err(method.span, format!("a database has no \"{other}\": query, one or exec (SQL), or find, find_one, insert, update or delete (a document database)")),
        };
        let Some(first) = args.first().filter(|a| a.name.is_none()) else {
            return err(span, format!("{database}.{} takes the SQL first, in quotes: its tables are the permission the deployment asks for", method.text));
        };
        let ExprKind::Text(sql) = &first.value.kind else {
            return err(first.value.span, "the SQL is written in quotes, as it is: its tables are the permission, and values go after it as $1, $2, …, never into it");
        };
        let tables = holon_core::sql::tables(sql, write).or_else(|why| err(first.value.span, format!("this SQL can't be sent: {why}")))?;
        if tables.reads.is_empty() && tables.writes.is_empty() {
            return err(first.value.span, "this SQL reads no table: what it selects, the flow can compute itself");
        }
        let mut params = vec![("database".to_string(), database.to_string()), ("sql".to_string(), sql.clone())];
        let mut values: Vec<&'a Expr> = Vec::new();
        for a in &args[1..] {
            match &a.name {
                None => values.push(&a.value),
                Some(n) if n.text == "expect" && write => match &a.value.kind {
                    ExprKind::Number { value, text } if value.fract() == 0.0 && *value >= 0.0 && *value < 1e9 => params.push(("expect".to_string(), text.clone())),
                    _ => return err(a.value.span, "expect: is how many rows it must change, a whole number"),
                },
                Some(n) => {
                    let takes = if write { "values, then expect:" } else { "values" };
                    return err(n.span, format!("{database}.{} has no \"{}\": it takes the SQL, then its {takes}", method.text, n.text));
                }
            }
        }
        if values.len() != tables.params {
            let wants = match tables.params {
                0 => "no values".to_string(),
                1 => "one value, for $1".to_string(),
                n => format!("{n} values, for $1 to ${n}"),
            };
            return err(span, format!("the SQL takes {wants}; {} given", values.len()));
        }
        let list = self.list_of(&values, span)?;
        let v = self.node(leaf, &params, span)?;
        let Val::Out { id, .. } = &v else { unreachable!() };
        let id = id.clone();
        self.connect(&list, &id, "params", span)?;
        Ok(self.out(&id))
    }

    /// `notes.find("notes", { owner: who }, sort: { at: -1 }, limit: 20)`, `find_one`, `insert`
    /// (a document), `update` (a filter, then `{ "$set": … }`), `delete` (a filter): the collection
    /// in quotes first (the permission), then record literals written in the call. Their keys and
    /// operators, and every constant in them, are frozen into the leaf's templates (documents.rs);
    /// each other value is a hole, `$1`, `$2`, … in the order written, its value wired in a list.
    fn document_call(&mut self, database: &str, method: &Name, args: &'a [Arg], span: Span) -> R<Val> {
        use holon_core::documents::{check, holes_in_order, Part};
        let m = method.text.as_str();
        let (leaf, parts): (&str, &[(&str, Part)]) = match m {
            "find" => ("db_find", &[("filter", Part::Filter)]),
            "find_one" => ("db_find_one", &[("filter", Part::Filter)]),
            "insert" => ("db_insert", &[("document", Part::Document)]),
            "update" => ("db_update", &[("filter", Part::Filter), ("update", Part::Update)]),
            _ => ("db_delete", &[("filter", Part::Filter)]),
        };
        let positional: Vec<&'a Arg> = args.iter().filter(|a| a.name.is_none()).collect();
        let Some(first) = positional.first() else {
            return err(span, format!("{database}.{m} takes the collection first, in quotes: it is the permission the deployment asks for"));
        };
        let ExprKind::Text(collection) = &first.value.kind else {
            return err(first.value.span, "the collection is written in quotes, as it is: it is the permission");
        };
        if !holon_core::documents::is_collection_name(collection) {
            return err(first.value.span, "a collection is letters, digits, _, - and ., and never system.… (the server's) or holon_… (the host's)");
        }
        let given = &positional[1..];
        // A find with no filter finds every document; every other call says what it selects.
        let needed = if m == "find" || m == "find_one" { 0 } else { parts.len() };
        if given.len() < needed || given.len() > parts.len() {
            let wants: Vec<&str> = parts.iter().map(|(n, _)| *n).collect();
            return err(span, format!("{database}.{m} takes the collection, then its {}", wants.join(", then its ")));
        }
        let mut params = vec![("database".to_string(), database.to_string()), ("collection".to_string(), collection.clone())];
        let mut values: Vec<&'a Expr> = Vec::new();
        let mut holes = std::collections::BTreeSet::new();
        for (i, (name, part)) in parts.iter().enumerate() {
            let text = match given.get(i) {
                Some(a) => {
                    let t = self.template(&a.value, &mut values, false)?;
                    let (_, h) = check(*part, &t.text()).or_else(|why| err(a.value.span, format!("this {name} can't be sent: {why}")))?;
                    holes.extend(h);
                    t.text()
                }
                None => "{}".to_string(),
            };
            params.push((name.to_string(), text));
        }
        let write = matches!(m, "update" | "delete");
        for a in args.iter().filter(|a| a.name.is_some()) {
            let n = a.name.as_ref().expect("named");
            match n.text.as_str() {
                "sort" if m == "find" || m == "find_one" => {
                    let t = self.template(&a.value, &mut values, true)?;
                    check(Part::Sort, &t.text()).or_else(|why| err(a.value.span, format!("this sort can't be sent: {why}")))?;
                    params.push(("sort".to_string(), t.text()));
                }
                "limit" if m == "find" => match &a.value.kind {
                    ExprKind::Number { value, text } if value.fract() == 0.0 && *value >= 1.0 && *value <= 100_000.0 => params.push(("limit".to_string(), text.clone())),
                    _ => return err(a.value.span, "limit: is how many documents at most, a whole number from 1 to 100000"),
                },
                "expect" if write => match &a.value.kind {
                    ExprKind::Number { value, text } if value.fract() == 0.0 && *value >= 0.0 && *value < 1e9 => params.push(("expect".to_string(), text.clone())),
                    _ => return err(a.value.span, format!("expect: is how many documents it must {}, a whole number", if m == "update" { "match" } else { "delete" })),
                },
                other => {
                    let takes = match m {
                        "find" => ", then sort: and limit:",
                        "find_one" => ", then sort:",
                        "update" | "delete" => ", then expect:",
                        _ => "",
                    };
                    return err(n.span, format!("{database}.{m} has no \"{other}\": it takes the collection, its records{takes}"));
                }
            }
        }
        holes_in_order(&holes).or_else(|why| err(span, why))?;
        let list = self.list_of(&values, span)?;
        let v = self.node(leaf, &params, span)?;
        let Val::Out { id, .. } = &v else { unreachable!() };
        let id = id.clone();
        self.connect(&list, &id, "params", span)?;
        Ok(self.out(&id))
    }

    /// A record literal written in a document call, as a template: its keys, and its constants
    /// (strings, numbers, true and false, and the lists and records of them), frozen; each other
    /// value a hole numbered after those in `values`, which it joins. `constant`: a sort, which
    /// has no holes.
    fn template(&self, e: &'a Expr, values: &mut Vec<&'a Expr>, constant: bool) -> R<holon_core::documents::Tpl> {
        use holon_core::documents::Tpl;
        let ExprKind::Record { spread, .. } = &e.kind else {
            return err(e.span, "a document call's filter, update, document and sort are records written in the call, { field: value, … }: their fields are the call's, never the data's");
        };
        if let Some(s) = spread {
            return err(s.span, "a document call's record is written whole: a spread would let the data choose its fields");
        }
        fn walk<'a>(e: &'a Expr, values: &mut Vec<&'a Expr>, constant: bool) -> R<Tpl> {
            Ok(match &e.kind {
                ExprKind::Text(t) => Tpl::Text(t.clone()),
                ExprKind::Number { text, .. } => Tpl::Number(text.clone()),
                ExprKind::Bool(b) => Tpl::Bool(*b),
                ExprKind::Paren(inner) => walk(inner, values, constant)?,
                ExprKind::List(items) => Tpl::List(items.iter().map(|i| walk(i, values, constant)).collect::<R<_>>()?),
                ExprKind::Record { spread: Some(s), .. } => return err(s.span, "a document call's record is written whole: a spread would let the data choose its fields"),
                // Its keys once each: a key written twice is refused as the text is read
                // (ts.rs's `no_key_twice`), wherever an object is written.
                ExprKind::Record { spread: None, fields } => Tpl::Object(fields.iter().map(|(k, v)| Ok((k.text.clone(), walk(v, values, constant)?))).collect::<R<_>>()?),
                _ if constant => return err(e.span, "a sort is the flow's: each field is 1 or -1, as written"),
                _ => {
                    values.push(e);
                    if values.len() > 100 {
                        return err(e.span, "a document call takes at most 100 values");
                    }
                    Tpl::Hole(values.len())
                }
            })
        }
        walk(e, values, constant)
    }

    /// A leaf or template placed with its arguments: positional ones are inputs in port order
    /// (a variadic leaf grows), named ones are inputs when the unit has that port, else params.
    /// `preset` params come from the sugar (`http.post`'s method and host).
    fn unit_call(&mut self, leaf: &str, inputs: &[WPort], defaults: &[WParam], preset: &[(String, String)], args: &'a [Arg], span: Span) -> R<Val> {
        let variadic = VARIADIC.contains(&leaf);
        let mut params: Vec<(String, String)> = preset.to_vec();
        let mut given: Vec<Option<&'a Expr>> = vec![None; inputs.len()];
        let mut extra: Vec<&'a Expr> = Vec::new();
        // A `fn:` argument: how many inputs it takes, and the values it captured, which the call
        // passes after its own extra inputs.
        let mut function: Option<(Applied, Span)> = None;
        let mut positional = 0;
        let zero_input = inputs.is_empty();
        // A sink's trigger, last, is never an argument in order: the block or `after` ties it.
        let fillable = if inputs.last().is_some_and(|p| p.name == TRIGGER) { inputs.len() - 1 } else { inputs.len() };
        for a in args {
            match &a.name {
                None if zero_input => {
                    // A leaf with no inputs takes its params in order: resume_token(paid).
                    let k = positional;
                    positional += 1;
                    let Some(p) = defaults.get(k) else { return err(a.value.span, format!("\"{leaf}\" takes no inputs, and has only {} params", defaults.len())) };
                    params.push((p.name().to_string(), self.literal_text(&a.value)?));
                }
                None => {
                    if positional < fillable {
                        given[positional] = Some(&a.value);
                    } else if variadic {
                        extra.push(&a.value);
                    } else {
                        return err(a.value.span, format!("\"{leaf}\" takes {fillable} inputs, {} given", positional + 1));
                    }
                    positional += 1;
                }
                Some(n) => {
                    let as_input = inputs.iter().position(|p| p.name == n.text).filter(|_| leaf != "default");
                    if let Some(k) = as_input {
                        if given[k].is_some() {
                            return err(n.span, format!("\"{}\" is given twice", n.text));
                        }
                        given[k] = Some(&a.value);
                    } else if defaults.iter().any(|p| p.name() == n.text) {
                        if params.iter().any(|(k, _)| *k == n.text) {
                            return err(n.span, format!("\"{}\" is given twice", n.text));
                        }
                        // A higher-order leaf's `fn` is a function; a family's (`math`) is a name.
                        let value = if n.text == "fn" && PASSES_EXTRA.contains(&leaf) {
                            let applied = self.fn_param(&a.value)?;
                            let hash = applied.hash.clone();
                            function = Some((applied, a.value.span));
                            hash
                        } else {
                            self.literal_text(&a.value)?
                        };
                        params.push((n.text.clone(), value));
                    } else {
                        return err(n.span, format!("\"{leaf}\" has no input or param \"{}\"", n.text));
                    }
                }
            }
        }
        for (k, p) in inputs.iter().enumerate() {
            if given[k].is_none() && !is_optional(leaf, &p.name) {
                return err(span, format!("\"{leaf}\": the input \"{}\" can't be left out", p.name));
            }
        }
        // Values first, so an argument's nodes are placed before the call's own.
        let mut vals: Vec<(String, Val)> = Vec::new();
        for (k, g) in given.iter().enumerate() {
            if let Some(e) = g {
                vals.push((inputs[k].name.clone(), self.expr(e)?));
            }
        }
        let captured = function.as_ref().map(|(f, _)| f.captured.clone()).unwrap_or_default();
        if let Some((Applied { takes, .. }, fn_span)) = &function
            && PASSES_EXTRA.contains(&leaf)
        {
            let gives = holon_core::function_takes(leaf) + extra.len() + captured.len();
            if *takes != gives {
                let item = match leaf {
                    "fold" => "the result so far and the item",
                    "sort_by" => "the two items it compares",
                    "json_parse" | "json_stringify" => "the key and the value",
                    _ => "the item",
                };
                let more = extra.len() + captured.len();
                let after = if more == 0 { String::new() } else { format!(", then {more} more") };
                return err(*fn_span, format!("\"{leaf}\" gives its function {gives} inputs ({item}{after}); this one takes {takes}"));
            }
        }
        let grown = inputs.len() + extra.len() + captured.len();
        // The extras are named as the "+" names them, before a trigger kept last (a parse's reach).
        let names = Self::variadic_ports(&inputs[..fillable], fillable + extra.len() + captured.len());
        for (i, e) in extra.iter().enumerate() {
            vals.push((names[fillable + i].clone(), self.expr(e)?));
        }
        for (i, c) in captured.into_iter().enumerate() {
            vals.push((names[fillable + extra.len() + i].clone(), c));
        }
        let v = self.node(leaf, &params, span)?;
        let Val::Out { id, .. } = &v else { unreachable!() };
        let id = id.clone();
        if grown > inputs.len() {
            self.b.arity(&id, grown).or_else(|e| err(span, e))?;
        }
        // A function that does something: the call takes its trigger, for the block to tie (in a
        // branch, only where the branch is taken, as a function placed there), and hands out what
        // its applications make.
        // A list method's function is a function's call to the reader (ts.rs `calls_function`):
        // tied whatever it is, one that only computes holding nothing back.
        if function.is_some() {
            self.placed += 1;
        }
        if let Some((f, _)) = &function
            && (f.trigger || f.effects || f.fails)
        {
            self.b.hands_out(&id, f.trigger, f.effects, f.fails).or_else(|e| err(span, e))?;
            if f.trigger && self.cur().branches > 0 {
                self.frame().branch_fns.push(id.clone());
            }
        }
        for (port, val) in &vals {
            self.connect(val, &id, port, span)?;
        }
        Ok(self.out(&id))
    }

    /// A `fn:` argument: a holon by name, or a function; its hash, how many inputs it takes, and
    /// the values a function captured from around it.
    fn fn_param(&mut self, e: &'a Expr) -> R<Applied> {
        match &e.kind {
            ExprKind::Name(n) if self.is_def(n) => {
                let h = self.holon(n, e.span)?;
                let trigger = h.inputs.last().is_some_and(|p| p.name == TRIGGER);
                let takes = h.inputs.len() - usize::from(trigger);
                let calls = self.b.call_outputs_of(&h.hash);
                let effects = h.outputs.iter().any(|p| p.ty == WType::Effect);
                // Its failure (`failed`, 2b) is no value: given on by the list method.
                let fails = h.outputs.iter().any(|p| p.name == FAILED);
                if h.outputs.iter().filter(|p| p.ty != WType::Effect && !calls.contains(&p.name) && p.name != FAILED).count() < 2 {
                    return Ok(Applied { hash: h.hash, takes, captured: vec![], trigger, effects, fails });
                }
                // `map` and `fold` read a function's one answer: one returning `{ a, b }` is
                // placed in a function of the same inputs that answers the record of them.
                self.lambdas += 1;
                let name = format!("fn_{}", self.lambdas);
                self.b.begin_holon(&name);
                self.frames.push(Frame::new(FrameKind::Lambda { captures: vec![] }));
                let id = self.b.place(&h, None);
                let placed = (|| {
                    for p in &h.inputs {
                        self.connect(&Val::In(p.name.clone()), &id, &p.name, e.span)?;
                    }
                    let out = self.out(&id);
                    self.whole(out, e.span)
                })();
                let frame = self.end_frame().expect("the function's frame");
                let Val::Out { id: rec, outputs, port, .. } = placed? else { unreachable!("a record") };
                let output = outputs.get(port).map(|o| o.name.clone()).unwrap_or_else(|| "out".into());
                let inputs: Vec<HolonPort> = h.inputs.iter().map(|p| HolonPort { name: p.name.clone(), unit: None }).collect();
                let mut outputs = vec![HolonPort { name: "out".into(), unit: None }];
                let mut wiring_out = vec![(rec.clone(), output.clone(), "out".to_string())];
                self.handed_effects((&rec, &output), &mut outputs, &mut wiring_out);
                let effects = outputs.len() > 1;
                if fails {
                    wiring_out.push((id.clone(), FAILED.into(), FAILED.into()));
                    outputs.push(HolonPort { name: FAILED.into(), unit: None });
                }
                let wrapped = self.b.end_holon_exact(&name, &inputs, &outputs, &frame.wiring_in, &wiring_out).or_else(|err_| err(e.span, err_))?;
                Ok(Applied { hash: wrapped.hash, takes, captured: vec![], trigger, effects, fails })
            }
            ExprKind::Name(n) => err(e.span, format!("\"{n}\" is not a holon: fn: takes a holon's name or fn(…) -> …")),
            ExprKind::Lambda { params, body } => self.lambda(params, body, e.span),
            _ => err(e.span, "fn: takes a holon's name or a function, fn(a, b) -> …"),
        }
    }
}

/// A higher-order leaf's function, lowered: its hash, how many inputs it takes before its trigger,
/// the values it captured from around it (for the call to pass after the item), whether it takes a
/// trigger (it does something, which its list method's call is tied for) and whether it hands out
/// Effects (core's `DID`).
struct Applied {
    hash: String,
    takes: usize,
    captured: Vec<Val>,
    trigger: bool,
    effects: bool,
    /// Whether a line of it can fail outside a `try`: its failure leaves by `failed` (S2 3).
    fails: bool,
}

/// A `match` pattern's value, for telling two patterns apart: `1` and `1.0` are one number, and
/// a number is never a text (`equals` doesn't coerce).
enum Pattern {
    Number(f64, String),
    Text(String),
    Bool(bool),
}

impl PartialEq for Pattern {
    fn eq(&self, other: &Pattern) -> bool {
        match (self, other) {
            (Pattern::Number(a, _), Pattern::Number(b, _)) => a == b,
            (Pattern::Text(a), Pattern::Text(b)) => a == b,
            (Pattern::Bool(a), Pattern::Bool(b)) => a == b,
            _ => false,
        }
    }
}

impl Pattern {
    fn text(&self) -> String {
        match self {
            Pattern::Number(_, t) => t.clone(),
            Pattern::Text(s) => format!("{s:?}"),
            Pattern::Bool(b) => b.to_string(),
        }
    }
}

fn pattern(e: &Expr) -> Option<Pattern> {
    Some(match &e.kind {
        ExprKind::Number { value, text } => Pattern::Number(*value, text.clone()),
        ExprKind::Text(s) => Pattern::Text(s.clone()),
        ExprKind::Bool(b) => Pattern::Bool(*b),
        _ => return None,
    })
}

/// A literal as `default` freezes it: its type and its text. Records and lists of literals are
/// `Json`.
fn literal_param(e: &Expr) -> Option<(&'static str, String)> {
    Some(match &e.kind {
        ExprKind::Number { text, .. } => ("Number", text.clone()),
        ExprKind::Duration { seconds, .. } => ("Number", number_text(*seconds)),
        ExprKind::Text(s) => ("Text", s.clone()),
        ExprKind::Bool(b) => ("Boolean", b.to_string()),
        ExprKind::Record { .. } | ExprKind::List(_) => ("Json", literal_json(e)?.to_string()),
        ExprKind::Paren(inner) => return literal_param(inner),
        _ => return None,
    })
}

/// A whole number as JSON writes one (`1`, not `1.0`).
fn json_number(n: f64) -> serde_json::Value {
    if n.fract() == 0.0 && n.abs() < 1e15 { json!(n as i64) } else { json!(n) }
}

fn literal_json(e: &Expr) -> Option<serde_json::Value> {
    Some(match &e.kind {
        ExprKind::Number { value, .. } => json_number(*value),
        ExprKind::Duration { seconds, .. } => json_number(*seconds),
        ExprKind::Text(s) => json!(s),
        ExprKind::Bool(b) => json!(b),
        ExprKind::Record { spread: None, fields } => {
            let mut m = serde_json::Map::new();
            for (k, v) in fields {
                m.insert(k.text.clone(), literal_json(v)?);
            }
            serde_json::Value::Object(m)
        }
        ExprKind::List(items) => serde_json::Value::Array(items.iter().map(literal_json).collect::<Option<_>>()?),
        ExprKind::Paren(inner) => return literal_json(inner),
        _ => return None,
    })
}

/// The ports [`Lowerer::numeric`] took up on this thread, each time it took one: for tests to hold
/// that asking whether a sum is a number does no more work as the sums nest deeper, counted rather
/// than timed (`nesting.rs`'s `no_entry_doubles_its_work_with_each_level_a_text_nests`).
#[cfg(test)]
pub(crate) mod asks {
    use std::cell::Cell;

    thread_local! {
        static ASKS: Cell<usize> = const { Cell::new(0) };
    }

    /// One port taken up.
    pub(crate) fn count() {
        ASKS.with(|a| a.set(a.get() + 1));
    }

    /// The ports taken up on this thread so far.
    pub(crate) fn so_far() -> usize {
        ASKS.with(Cell::get)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::composites::Names;
    use crate::builder::UnitSettings;
    use crate::flow::{derive_server, flow_unit};
    use crate::lang::ts;
    use crate::{samples, text, to_hex};
    use holon_core::{parse_hash, MapResolver, Resolver};

    /// The unit a document deploys as, through the real core.
    fn hash_of(doc: &FlowDocument) -> String {
        let mut store = MapResolver::new();
        text::restore(doc, &mut store, &Names::new());
        let port = doc.server.as_ref().map(|s| s.port.as_str()).unwrap_or("");
        to_hex(&flow_unit(&doc.nodes, &doc.edges, &mut store, port, doc.unit_settings()).unwrap_or_else(|e| panic!("{e}")))
    }

    /// Every sample's text (samples/*.holon.ts): the natural form, as fmt writes it.
    pub(crate) fn sample_texts() -> Vec<(&'static str, &'static str)> {
        samples::samples().iter().map(|s| (s.name, s.text)).collect()
    }

    /// A flow in TypeScript's syntax, read and lowered.
    fn compiled(src: &str) -> Lowered {
        ts::compile(src).unwrap_or_else(|e| panic!("{e}\n{src}"))
    }

    /// Where a text's mistake is said, and what it says.
    fn error(src: &str) -> (u32, u32, String) {
        let e = ts::compile(src).expect_err(src);
        (e.span.start.line, e.span.start.col, e.message)
    }

    /// The leaves placed, by name, in order.
    fn leaves(doc: &FlowDocument) -> Vec<String> {
        doc.nodes.iter().map(|n| n.data.name.clone()).collect()
    }

    /// A condition that is a Boolean (a comparison, a `!`, `&&` and `||` of them, a choice among
    /// them) is read as it is: only a value that isn't one is read through `is_truthy`.
    #[test]
    fn a_boolean_condition_is_read_as_it_is() {
        let d = compiled(
            r#"import { flow, route } from "holon"

flow("t", { deployment: { port: 8000 } })

route.post("/n", (req) => {
  const big = req.json.n > 1
  const on = (req.json.m === 2 ?? false) || !big
  return big && !(req.json.n === 3) ? (on ? "on" : "off") : "small"
})
"#,
        )
        .doc;
        assert!(!leaves(&d).iter().any(|l| l == "is_truthy"), "{:?}", leaves(&d));
        let d = compiled(
            r#"import { flow, route } from "holon"

flow("t", { deployment: { port: 8000 } })

route.post("/n", (req) => (req.json.s ? "some" : "none"))
"#,
        )
        .doc;
        assert_eq!(leaves(&d).iter().filter(|l| *l == "is_truthy").count(), 1, "{:?}", leaves(&d));
    }

    /// A handler is one composite. An input a leaf works without (an http_request's headers and
    /// body, a listing's prefix and after) stays unbound in it, as in a route: promoted to the
    /// boundary it would be wired but absent, and core would hold the leaf back on every run (a
    /// clock that never called out, or never listed its collection).
    #[test]
    fn a_clock_leaves_optional_inputs_unbound() {
        let got = compiled(
            r#"import { every, flow, length } from "holon"
import state from "state"
import items from "collection:items"
import h from "host:h.example"

flow("poll")

every("10s", async () => {
  const page = await h.get("/")
  const recent = items.list({ limit: 5 })
  state.last = { status: page.status, n: length(Object.keys(recent)) }
})
"#,
        );
        let mut store = MapResolver::new();
        let server = derive_server(&got.doc.nodes, &got.doc.edges, &mut store, "", got.doc.unit_settings());
        assert_eq!(server.errors, Vec::<String>::new());
        let unit = store.resolve(&parse_hash(&server.clocks[0].hash).unwrap()).expect("the clock's unit is stored");
        let inputs: Vec<&str> = unit.inputs.iter().map(|p| p.name.as_str()).collect();
        assert!(inputs.is_empty(), "headers, body, prefix and after stay unbound, not {inputs:?}");
    }

    /// A family leaf's parameter outside its values is refused where it is written, in core's
    /// words; one of its values is placed.
    #[test]
    fn a_family_parameter_outside_its_values_is_refused_where_it_is_written() {
        let src = |op: &str| format!("import {{ action, compare, flow }} from \"holon\"\n\nflow(\"f\")\n\nexport const t = action((a) => {{\n  return compare(a, 1, {{ op: \"{op}\" }})\n}})\n");
        assert_eq!(error(&src("~")), (6, 10, "compare's op is one of =, !=, <, <=, >, >=: \"~\" isn't one".into()));
        let d = compiled(&src("<=")).doc;
        let compare = d.nodes.iter().find(|n| n.data.name == "compare").expect("a compare");
        assert_eq!(compare.param("op"), "<=");
    }

    /// An action returning `body`, its input `x` and a number `n` bound first.
    fn number_flow(body: &str) -> String {
        format!("import {{ action, flow }} from \"holon\"\n\nflow(\"f\")\n\nexport const t = action((x) => {{\n  let n = parseFloat(x.n)\n{body}\n}})\n")
    }

    /// JavaScript's number forms read as their leaves, each with its params: the operators, the
    /// unary ones, `Math`, `Number`, the globals and a number's methods.
    #[test]
    fn javascript_s_number_forms_read_as_their_leaves() {
        let placed = |expr: &str, leaf: &str| {
            let d = compiled(&number_flow(&format!("  return {expr}"))).doc;
            let node = d.nodes.iter().rev().find(|n| n.data.name == leaf).unwrap_or_else(|| panic!("{expr}: no {leaf} in {:?}", leaves(&d)));
            ["fn", "op", "test", "coerce", "grammar", "style"].iter().filter(|k| interface_of(leaf).is_some_and(|u| u.params.iter().any(|p| p.name() == **k))).map(|k| format!("{k}={}", node.param(k))).collect::<Vec<_>>().join(",")
        };
        let cases: &[(&str, &str, &str)] = &[
            ("n % 3", "remainder", ""),
            ("n ** 2", "power", ""),
            ("Math.pow(n, 2)", "power", ""),
            ("n & 3", "bitwise", "op=and"),
            ("n | 3", "bitwise", "op=or"),
            ("n ^ 3", "bitwise", "op=xor"),
            ("n << 3", "bitwise", "op=shl"),
            ("n >> 3", "bitwise", "op=shr"),
            ("n >>> 3", "bitwise", "op=ushr"),
            ("~n", "bitwise", "op=xor"),
            ("Math.imul(n, 3)", "bitwise", "op=imul"),
            ("Math.round(n)", "math", "fn=round"),
            ("Math.f16round(n)", "math", "fn=f16round"),
            ("Math.max(n, 1, 2)", "max", ""),
            ("Math.min(n, 1)", "min", ""),
            ("Math.max(...x.xs)", "aggregate", "fn=max"),
            ("Math.hypot(n, 1)", "aggregate", "fn=hypot"),
            ("Math.sumPrecise(x.xs)", "aggregate", "fn=sum_precise"),
            ("Math.atan2(n, 1)", "atan2", ""),
            ("Number.isFinite(n)", "number_test", "test=finite,coerce=none"),
            ("Number.isInteger(n)", "number_test", "test=integer,coerce=none"),
            ("Number.isSafeInteger(n)", "number_test", "test=safe_integer,coerce=none"),
            ("isNaN(x.s)", "number_test", "test=nan,coerce=number"),
            ("isFinite(x.s)", "number_test", "test=finite,coerce=number"),
            ("+x.s", "to_number", "grammar=number"),
            ("-n", "negate", ""),
            ("Number(x.s)", "to_number", "grammar=number"),
            ("parseFloat(x.s)", "to_number", "grammar=float"),
            ("Number.parseInt(x.s, 16)", "to_number", "grammar=int"),
            ("n.toFixed(2)", "number_format", "style=fixed"),
            ("n.toPrecision(3)", "number_format", "style=precision"),
            ("n.toExponential()", "number_format", "style=exponential"),
            ("n.toString(16)", "number_format", "style=string"),
            ("n.toString()", "number_format", "style=string"),
            ("x.s.toString(2)", "number_format", "style=string"),
        ];
        for (expr, leaf, params) in cases {
            assert_eq!(placed(expr, leaf), *params, "{expr}");
        }
        // The constants are their literals; `Number.isNaN` is false.
        for (expr, value) in [("Math.PI", "3.141592653589793"), ("Number.MAX_SAFE_INTEGER", "9007199254740991"), ("Number.MIN_VALUE", "5e-324"), ("Number.isNaN(n)", "false")] {
            let d = compiled(&number_flow(&format!("  return {{ v: {expr}, n }}"))).doc;
            assert!(d.nodes.iter().any(|c| c.data.name == "const" && c.param("value") == value), "{expr}: {:?}", leaves(&d));
        }
    }

    /// Each form lowers to the unit its spelled-out form does: `~x` to `x ^ -1`, a compound
    /// assignment to its operator; `-x` is its own step, never `x * -1` (stage 3, 2026-12-22: its
    /// failure says "cannot negate").
    #[test]
    fn a_number_form_is_the_unit_of_what_it_stands_for() {
        let same = [
            ("return ~n", "return n ^ -1"),
            ("return +x.s", "return Number(x.s)"),
            ("return Math.pow(n, 2)", "return n ** 2"),
            ("return Number.parseFloat(x.s)", "return parseFloat(x.s)"),
            ("n %= 3\n  return n", "n = n % 3\n  return n"),
            ("n **= 2\n  return n", "n = n ** 2\n  return n"),
            ("n &= 3\n  n |= 4\n  n ^= 5\n  return n", "n = n & 3\n  n = n | 4\n  n = n ^ 5\n  return n"),
            ("n <<= 1\n  n >>= 2\n  n >>>= 3\n  return n", "n = n << 1\n  n = n >> 2\n  n = n >>> 3\n  return n"),
        ];
        for (form, spelled) in same {
            let (a, b) = (compiled(&number_flow(&format!("  {form}"))), compiled(&number_flow(&format!("  {spelled}"))));
            assert_eq!(hash_of(&a.doc), hash_of(&b.doc), "{form} is {spelled}");
        }
        // `-(n * 2) * 3`: a negation of the product, multiplied, as written.
        let d = compiled(&number_flow("  return -(n * 2) * 3")).doc;
        assert_eq!(leaves(&d).iter().filter(|l| *l == "multiply").count(), 2);
        assert_eq!(leaves(&d).iter().filter(|l| *l == "negate").count(), 1);
        let (a, b) = (compiled(&number_flow("  return -n")), compiled(&number_flow("  return n * -1")));
        assert_ne!(hash_of(&a.doc), hash_of(&b.doc), "-n is its own step");
    }

    fn list_flow(body: &str) -> String {
        format!("import {{ action, called_on, flat, flow, get, head, indices, range, reverse, tail }} from \"holon\"\n\nflow(\"f\")\n\nexport const t = action((x) => {{\n  const xs = x.xs\n{body}\n}})\n")
    }

    /// JavaScript's list forms read as their leaves, each with its params: the methods that take
    /// a function, the value forms, the spreads and `Array`'s.
    #[test]
    fn javascript_s_list_forms_read_as_their_leaves() {
        let placed = |expr: &str, leaf: &str| {
            let d = compiled(&list_flow(&format!("  return {expr}"))).doc;
            let node = d.nodes.iter().rev().find(|n| n.data.name == leaf).unwrap_or_else(|| panic!("{expr}: no {leaf} in {:?}", leaves(&d)));
            ["mode", "depth"].iter().filter(|k| interface_of(leaf).is_some_and(|u| u.params.iter().any(|p| p.name() == **k))).map(|k| format!("{k}={}", node.param(k))).collect::<Vec<_>>().join(",")
        };
        let cases = [
            ("xs.at(-1)", "at", ""),
            ("[...xs.keys()]", "indices", ""),
            ("Array.from(xs.keys())", "indices", ""),
            ("[...xs.entries()]", "entries", ""),
            ("xs.some((v) => v > 1)", "any", ""),
            ("xs.every((v) => v > 1)", "all", ""),
            ("xs.filter((v) => v > 1)", "filter", ""),
            ("xs.find((v) => v > 1)", "find", ""),
            ("xs.findIndex((v) => v > 1)", "find_index", ""),
            ("xs.findLast((v) => v > 1)", "find_last", ""),
            ("xs.findLastIndex((v) => v > 1)", "find_last_index", ""),
            ("xs.toSorted((a, b) => a - b)", "sort_by", ""),
            ("[...xs].sort((a, b) => a - b)", "sort_by", ""),
            ("xs.includes(1)", "includes", ""),
            ("xs.indexOf(1)", "index_of", ""),
            ("xs.lastIndexOf(1)", "last_index_of", ""),
            ("xs.toReversed()", "reverse", ""),
            ("[...xs].reverse()", "reverse", ""),
            ("xs.slice(1, -1)", "slice", "mode=end"),
            ("xs.slice(1)", "slice", "mode=end"),
            ("xs.toSpliced(1, 1, 2)", "to_spliced", ""),
            ("xs.with(0, 1)", "with_item", ""),
            ("[...xs].fill(0)", "fill", ""),
            ("[...xs].copyWithin(0, 1)", "copy_within", ""),
            ("xs.toSorted()", "sort", ""),
            ("[...xs].sort()", "sort", ""),
            ("xs.flat()", "flat", "depth=1"),
            ("xs.flat(2)", "flat", "depth=2"),
            ("xs.flat(Infinity)", "flat", "depth=all"),
            ("xs.flatMap((v) => [v, v])", "flat", "depth=1"),
            ("Array.isArray(xs)", "is_list", ""),
            ("[...new Set(xs)]", "unique", ""),
            ("Array.from(new Set(xs))", "unique", ""),
        ];
        for (expr, leaf, params) in cases {
            assert_eq!(placed(expr, leaf), params, "{expr}");
        }
        // A function's own named so isn't the method's leaf.
        let own = "import { action, flow } from \"holon\"\n\nflow(\"f\")\n\nfunction filter(xs) {\n  return xs.toReversed()\n}\n\nexport const t = action((x) => filter(x.xs).filter((v) => v > 1))\n";
        assert_eq!(leaves(&compiled(own).doc).iter().filter(|l| *l == "filter").count(), 2, "the function, and the leaf");
    }

    /// Each list form lowers to the unit its spelled-out form does (lists.md, "Reader changes"):
    /// an index to `indices` and `get`, `reduce` without a start to `head` and `tail`, the value
    /// form of a change in place, `Array.from` and the spreads to the list they give, and a
    /// parameter a function leaves out or doesn't use to one it doesn't use. A method reads what
    /// it is called on first, through the check named by the method (stage 3 step 8), spelled out
    /// as `called_on(xs, { name })`; a list written in place, `[...xs]`, needs none.
    #[test]
    fn a_list_form_is_the_unit_of_what_it_stands_for() {
        let same = [
            ("return xs.map((v, i) => v + i)", "return [...xs.map((_, i) => i)].map((i) => get(xs, i) + i)"),
            ("return xs.map((v, i) => i)", "return indices(called_on(xs, { name: \"map\" }))"),
            ("return xs.map((v) => v)", "return called_on(xs, { name: \"map\" })"),
            ("return xs.reduce((a, b) => a + b)", "const r = called_on(xs, { name: \"reduce\" })\n  return [...tail(r)].reduce((a, b) => a + b, head(r))"),
            ("return xs.reduceRight((a, b) => a + b, 0)", "return [...reverse(called_on(xs, { name: \"reduceRight\" }))].reduce((a, b) => a + b, 0)"),
            ("return xs.flatMap((v) => [v])", "return flat([...called_on(xs, { name: \"flatMap\" })].map((v) => [v]))"),
            ("return Array.from({ length: 3 }, (_, i) => i * 2)", "return [...range(3)].map((i) => i * 2)"),
            ("return Array.from({ length: 3 }, () => 0)", "return [...range(3)].map((_) => 0)"),
            ("return Array.from({ length: 3 }, (v, i) => i)", "return range(3)"),
            ("return Array.from(xs, (v) => v * 2)", "return [...xs].map((v) => v * 2)"),
            ("return Array.from(xs)", "return xs"),
            ("return Array.of(1, 2)", "return [1, 2]"),
            ("return [...xs.values()]", "return called_on(xs, { name: \"values\" })"),
            ("return xs.slice()", "return called_on(xs, { name: \"slice\" })"),
            ("return xs.join()", "return xs.join(\",\")"),
            ("return xs.concat([1], 2, \"a\")", "return [...called_on(xs, { name: \"concat\" }), ...[1], 2, \"a\"]"),
            ("return xs.flat(1)", "return xs.flat()"),
            ("return xs.toSorted(() => 0)", "return xs.toSorted((_, __) => 0)"),
            ("return xs.filter(() => true)", "return xs.filter((_) => true)"),
            ("const ys = [3, 1]\n  return ys.sort()", "const ys = [3, 1]\n  return ys.toSorted()"),
            ("let ys = [3, 1]\n  ys = ys.reverse()\n  return ys", "let ys = [3, 1]\n  ys = ys.toReversed()\n  return ys"),
            ("return xs.toSpliced(1, 0, ...x.ys, 2)", "return xs.toSpliced(1, 0, ...[...x.ys, 2])"),
        ];
        for (form, spelled) in same {
            let (a, b) = (compiled(&list_flow(&format!("  {form}"))), compiled(&list_flow(&format!("  {spelled}"))));
            assert_eq!(hash_of(&a.doc), hash_of(&b.doc), "{form} is {spelled}");
        }
        // A parameter the function doesn't use is held inside it by a node nothing reads.
        let d = compiled(&list_flow("  return xs.map((_) => 1)")).doc;
        let units: Vec<holon_core::Unit> = d.units.as_ref().unwrap().iter().map(|h| holon_core::decode_preimage(&(0..h.len()).step_by(2).map(|i| u8::from_str_radix(&h[i..i + 2], 16).unwrap()).collect::<Vec<u8>>()).unwrap()).collect();
        let held = units.iter().any(|u| matches!(&u.body, holon_core::UnitBody::Composite { children, edges } if u.inputs.len() == 1 && u.inputs[0].name == "_" && children.len() == 2 && edges.iter().any(|e| e.from_child == holon_core::BOUNDARY && e.from_port == 0)));
        assert!(held, "the function (_) => 1: a const, and the node holding _");
    }

    fn record_flow(body: &str) -> String {
        format!("import {{ action, flow, insert, merge, type_of }} from \"holon\"\n\nflow(\"f\")\n\nexport const t = action((x) => {{\n  const r = x.r\n{body}\n}})\n")
    }

    /// JavaScript's record, JSON and date forms read as their leaves, each with the params it
    /// sets (`fn` where a function is given).
    #[test]
    fn javascript_s_record_and_date_forms_read_as_their_leaves() {
        let placed = |expr: &str, leaf: &str| {
            let d = compiled(&record_flow(&format!("  return {expr}"))).doc;
            let node = d.nodes.iter().rev().find(|n| n.data.name == leaf).unwrap_or_else(|| panic!("{expr}: no {leaf} in {:?}", leaves(&d)));
            let params = interface_of(leaf).map(|u| u.params.iter().map(|p| p.name().to_string()).collect::<Vec<_>>()).unwrap_or_default();
            params.iter().filter(|k| !node.param(k).is_empty()).map(|k| if k == "fn" { k.clone() } else { format!("{k}={}", node.param(k)) }).collect::<Vec<_>>().join(",")
        };
        let cases = [
            ("Object.values(r)", "values", ""),
            ("Object.entries(r)", "entries", ""),
            ("Object.fromEntries(x.pairs)", "from_entries", ""),
            ("Object.getOwnPropertyNames(r)", "keys", ""),
            ("Object.groupBy(x.xs, (v) => v.kind)", "group_by", "fn"),
            ("Object.hasOwn(r, \"k\")", "has", ""),
            ("r.hasOwnProperty(\"k\")", "has", ""),
            ("\"k\" in r", "has", ""),
            ("Object.is(r, x.s)", "same_value", ""),
            ("typeof r", "type_of", ""),
            ("{ ...r, ...x.s }", "merge", ""),
            ("Object.assign({}, r, x.s)", "merge", ""),
            ("{ [x.k]: 1 }", "insert", ""),
            ("JSON.parse(x.t, (k, v) => [k, v])", "json_parse", "fn"),
            ("JSON.stringify(r, null, 2)", "json_stringify", "indent=  "),
            ("JSON.stringify(r, undefined, 20)", "json_stringify", "indent=          "),
            ("JSON.stringify(r, [\"id\", \"name\"])", "json_stringify", "keys=[\"id\",\"name\"]"),
            ("JSON.stringify(r, (k, v) => [k, v], \"\\t\")", "json_stringify", "indent=\t,fn"),
            ("new Date(x.t).getTime()", "date_part", "part=time"),
            ("new Date(x.t).valueOf()", "date_part", "part=time"),
            ("new Date(x.t).getUTCFullYear()", "date_part", "part=year"),
            ("new Date(x.t).getUTCHours()", "date_part", "part=hours"),
            ("new Date(x.t).toISOString()", "date_text", "format=iso"),
            ("new Date(x.t).toJSON()", "date_text", "format=iso"),
            ("new Date(x.t).toUTCString()", "date_text", "format=utc"),
            ("new Date(x.t).setUTCHours(1, 2)", "date_set", "part=hours"),
            ("new Date(x.t).setUTCFullYear(2001)", "date_set", "part=year"),
            ("Date.UTC(2000, 1, 29)", "date_utc", ""),
            ("Date.parse(x.t)", "date_parse", ""),
        ];
        for (expr, leaf, params) in cases {
            assert_eq!(placed(expr, leaf), params, "{expr}");
        }
    }

    /// Each record and date form lowers to the unit its spelled-out form does: a literal read
    /// left to right, a Date bound to a name its time value, and the copies the value itself.
    #[test]
    fn a_record_or_date_form_is_the_unit_of_what_it_stands_for() {
        let same = [
            ("return { ...r, ...x.s, ...x.u }", "return merge(r, x.s, x.u)"),
            ("return { a: 1, ...r }", "return merge({ a: 1 }, r)"),
            ("return { ...r, a: 1, ...x.s }", "return merge({ ...r, a: 1 }, x.s)"),
            ("return { ...r, [x.k]: 1 }", "return insert(r, x.k, 1)"),
            ("return { [x.k]: 1, b: 2 }", "return { ...insert({}, x.k, 1), b: 2 }"),
            ("return Object.assign({}, r)", "return r"),
            ("return Object.assign({ a: 1 }, r)", "return { a: 1, ...r }"),
            ("return Object.freeze(r)", "return r"),
            ("return structuredClone(r)", "return r"),
            ("return Object.create(null)", "return {}"),
            ("const s = { ...r }\n  Object.assign(s, x.u)\n  return s", "return { ...r, ...x.u }"),
            ("return typeof r === \"object\"", "return (type_of(r) ?? \"undefined\") === \"object\""),
            ("return \"k\" in r", "return Object.hasOwn(r, \"k\")"),
            ("return JSON.stringify(r, null, \"  \")", "return JSON.stringify(r, undefined, 2)"),
            ("return JSON.stringify(r, null)", "return JSON.stringify(r)"),
            ("const d = new Date(x.t)\n  return d.getUTCFullYear()", "return new Date(new Date(x.t).getTime()).getUTCFullYear()"),
            ("const d = new Date(x.t)\n  return d.getTime()", "return new Date(x.t).getTime()"),
            ("const d = new Date(x.t)\n  d.setUTCHours(0, 0, 0, 0)\n  return d.toISOString()", "return new Date(new Date(new Date(x.t).getTime()).setUTCHours(0, 0, 0, 0)).toISOString()"),
            ("const d = new Date(x.t)\n  const e = new Date(d)\n  return e.getUTCDate()", "return new Date(new Date(x.t).getTime()).getUTCDate()"),
            ("const d = new Date(x.t)\n  const ms = d.setUTCHours(0)\n  return [ms, d.toISOString()]", "const s = new Date(new Date(x.t).getTime()).setUTCHours(0)\n  return [s, new Date(s).toISOString()]"),
            ("const d = new Date(x.t)\n  return d.setUTCDate(1)", "return new Date(new Date(x.t).getTime()).setUTCDate(1)"),
            ("const f = { a: 1 }\n  Object.freeze(f)\n  return f", "return { a: 1 }"),
            ("const d = new Date(x.t)\n  d.setTime(d.getTime() + 5)\n  return d.getUTCDay()", "return new Date(new Date(new Date(x.t).getTime() + 5).getTime()).getUTCDay()"),
        ];
        for (form, spelled) in same {
            let (a, b) = (compiled(&record_flow(&format!("  {form}"))), compiled(&record_flow(&format!("  {spelled}"))));
            assert_eq!(hash_of(&a.doc), hash_of(&b.doc), "{form} is {spelled}");
        }
    }

    /// The record and date forms a flow can't have are refused, each naming what it can write.
    #[test]
    fn the_record_and_date_forms_a_flow_lacks_are_refused() {
        let refused = |body: &str| error(&record_flow(&format!("  {body}"))).2;
        let cases = [
            ("return new Date()", "new Date() is the time now, which a flow reads from its clock: import { now } from \"holon:clock\", in seconds, and new Date(now * 1000) is its date"),
            ("return Date.now()", "Date.now() is the time now, which a flow reads from its clock: import { now } from \"holon:clock\", in seconds, so now * 1000"),
            ("return new Date(2000, 1)", "new Date(y, m, …) is local time, which a flow has none of: new Date(Date.UTC(y, m, …)) is the date in UTC"),
            ("return new Date(x.t)", "new Date(x.t) is a Date, which a flow holds as its time value and reads by its methods: new Date(x.t).getTime() is the number, new Date(x.t).toISOString() the text; or name it, const d = new Date(x.t)"),
            ("const d = new Date(x.t)\n  return d", "\"d\" is a Date, which a flow holds as its time value and reads by its methods: d.getTime() is the number, d.toISOString() the text"),
            ("return new Date(x.t).getHours()", "a flow has no local time, only UTC: new Date(x.t).getUTCHours(…)"),
            ("return new Date(x.t).toString()", "a flow has no local time, only UTC: new Date(x.t).toISOString(), or new Date(x.t).toUTCString()"),
            ("const d = new Date(x.t)\n  const t = [d.setUTCHours(1)]\n  return d.getTime()", "\"d\" is read after d.setUTCHours(…) changed it in place: give the change a statement of its own, d.setUTCHours(…), and read d after it"),
            ("const d = new Date(x.t)\n  const t = [d.setUTCHours(1)]\n  return [t, d]", "\"d\" is a Date, which a flow holds as its time value and reads by its methods: d.getTime() is the number, d.toISOString() the text"),
            ("const f = Object.freeze({ a: 1 })\n  f.a = 2\n  return f", "\"f\" is frozen, and a change in place would throw in JavaScript: write a new record, const copy = { ...f, k: v }"),
            ("const f = { a: 1 }\n  Object.seal(f)\n  delete f.a\n  return f", "\"f\" is frozen, and a change in place would throw in JavaScript: write a new record, const copy = { ...f, k: v }"),
            ("const f = Object.freeze({ a: 1 })\n  Object.assign(f, x.s)\n  return f", "\"f\" is frozen, and a change in place would throw in JavaScript: write a new record, const copy = { ...f, k: v }"),
            ("return new Date(x.t).setUTCDate(1, 2)", "setUTCDate takes one number: d.setUTCDate(n)"),
            ("return new Date(x.t).setUTCHours()", "setUTCHours takes 1 to 4 numbers, from its own part on"),
            ("return x.t.getUTCHours()", "getUTCHours is a Date's: new Date(x).getUTCHours(…), x a time value or a text, or a Date bound with const d = new Date(x)"),
            ("return Date.UTC()", "Date.UTC takes a year and, if there are, a month (from 0), date, hours, minutes, seconds and milliseconds: Date.UTC(2000, 1, 29)"),
            ("return new Map()", "a flow's map is a record, by text key: {} to start, r[k] to read, { ...r, [k]: v } to add"),
            ("return r instanceof Array", "a flow's values have no classes: Array.isArray(x) tells a list, typeof x the rest"),
            ("return Object.assign(r, x.s)", "Object.assign changes its first record in place, which a flow's record doesn't: { ...a, ...b } is the record they make together"),
            ("Object.assign(x.r, x.s)\n  return 1", "Object.assign changes its first record in place, which a flow's record doesn't: { ...a, ...b } is the record they make together"),
            ("return Object.defineProperty(r, \"k\", {})", "a record holds values by key, with no descriptors and no prototype: { ...r, k: v } is r with k"),
            ("return Object.isFrozen(r)", "a flow's values never change in place, so each is frozen already: Object.isFrozen has nothing to tell"),
            ("return Object.create(r)", "a record has no prototype: Object.create(null) is {}, and nothing else is made this way"),
            ("return Object.values(r, 1)", "Object.values takes one record: Object.values(r)"),
            ("return JSON.stringify(r, x.keys)", "JSON.stringify's replacer is written in place: null, a list of keys, [\"id\", \"name\"], or a function of each key and value, (k, v) => …"),
            ("return JSON.stringify(r, null, x.n)", "JSON.stringify's indent is written in place: a number of spaces, 2, or a text, \"\\t\""),
            ("return JSON.stringify(r, [1])", "a replacer's keys are texts written in place: [\"id\", \"name\"]"),
            ("return JSON.parse(x.t, (k, v, w) => v)", "JSON.parse's function takes the key and the value: (k, v) => …"),
            ("return Object.groupBy(x.xs, (v, i) => i)", "groupBy's function takes the item: (x) => …; an index isn't passed"),
        ];
        for (body, want) in cases {
            assert_eq!(refused(body), want, "{body}");
        }
    }

    /// The forms a flow can't have are refused, each naming what it can write.
    #[test]
    fn the_number_forms_a_flow_lacks_are_refused() {
        let refused = |body: &str| error(&number_flow(&format!("  return {body}"))).2;
        assert!(refused("Math.random()").contains("import { random } from \"holon:random\""));
        assert!(refused("Math.max(n)").starts_with("Math.max takes two numbers or more"));
        assert!(refused("Math.sqrt(n, 2)").starts_with("Math.sqrt takes one number"));
        assert!(refused("Math.clamp(n)").starts_with("Math has no \"clamp\""));
        assert!(refused("Math.TAU").starts_with("Math.TAU isn't a value: Math's constants are Math.E"));
        assert!(refused("Number.NaN").starts_with("a flow has no NaN or Infinity"));
        assert!(refused("NaN").starts_with("NaN isn't a value a flow has"));
        assert!(refused("Infinity").starts_with("Infinity isn't a value a flow has"));
        assert!(refused("Math").starts_with("Math is a namespace"));
        assert!(refused("parseInt(x.s, 16, 2)").starts_with("parseInt takes a text and a radix"));
        assert!(refused("n.toLocaleString()").starts_with("a flow has no locale"));
    }

    /// An action returning `body`, its input `x`, a text `s` and a number `n` bound first.
    fn text_flow(body: &str) -> String {
        format!("import {{ action, append, called_on, concat, extend, flow, length, text_length }} from \"holon\"\n\nflow(\"f\")\n\nexport const t = action((x) => {{\n  const s = x.s.trim()\n  const n = parseFloat(x.n)\n{body}\n}})\n")
    }

    /// JavaScript's text forms read as their leaves, each with its params: a text's methods,
    /// `String`'s, the URI functions, `btoa` and `atob`, and `.length` on a known text or list.
    #[test]
    fn javascript_s_text_forms_read_as_their_leaves() {
        let placed = |expr: &str, leaf: &str| {
            let d = compiled(&text_flow(&format!("  return {expr}"))).doc;
            let node = d.nodes.iter().rev().find(|n| n.data.name == leaf).unwrap_or_else(|| panic!("{expr}: no {leaf} in {:?}", leaves(&d)));
            ["mode", "at", "side", "count", "form", "set", "bytes", "op"].iter().filter(|k| interface_of(leaf).is_some_and(|u| u.params.iter().any(|p| p.name() == **k))).map(|k| format!("{k}={}", node.param(k))).collect::<Vec<_>>().join(",")
        };
        let cases = [
            ("s.length", "text_length", ""),
            ("s.split(\",\").length", "length", ""),
            ("s.charAt(1)", "text_at", ""),
            ("s.charCodeAt(0)", "code_at", "mode=unit"),
            ("s.codePointAt(0)", "code_at", "mode=point"),
            ("String.fromCharCode(97, 98)", "from_codes", "mode=unit"),
            ("String.fromCodePoint(128512)", "from_codes", "mode=point"),
            ("s.startsWith(\"a\")", "text_contains", "at=start"),
            ("s.endsWith(\"a\", 3)", "text_contains", "at=end"),
            ("s.includes(\"a\", 1)", "includes", ""),
            ("s.indexOf(\"a\", 1)", "index_of", ""),
            ("s.lastIndexOf(\"a\", 1)", "last_index_of", ""),
            ("s.slice(1, -1)", "slice", "mode=end"),
            ("s.substring(1, 3)", "slice", "mode=substring"),
            ("s.split(\",\", 2)", "split", ""),
            ("s.trim()", "trim", "side=both"),
            ("s.trimStart()", "trim", "side=start"),
            ("s.trimEnd()", "trim", "side=end"),
            ("s.padStart(5, \"0\")", "pad", "side=start"),
            ("s.padEnd(5)", "pad", "side=end"),
            ("s.repeat(3)", "repeat", ""),
            ("s.replace(\"a\", \"b\")", "replace", "count=first"),
            ("s.replaceAll(\"a\", \"b\")", "replace", "count=all"),
            ("s.normalize()", "normalize", "form=NFC"),
            ("s.normalize(\"NFKD\")", "normalize", "form=NFKD"),
            ("s.isWellFormed()", "is_well_formed", ""),
            ("s.toWellFormed()", "concat", ""),
            ("s.concat(\"-\", n)", "concat", ""),
            ("s.toLocaleUpperCase()", "uppercase", ""),
            ("encodeURIComponent(s)", "uri_encode", "set=component"),
            ("encodeURI(s)", "uri_encode", "set=uri"),
            ("decodeURIComponent(s)", "uri_decode", "set=component"),
            ("decodeURI(s)", "uri_decode", "set=uri"),
            ("btoa(s)", "base64", "mode=encode,bytes=latin1"),
            ("atob(s)", "base64", "mode=decode,bytes=latin1"),
            ("String(n)", "as_text", ""),
            ("x.s.toString()", "as_text", ""),
            ("\"n=\" + n", "add", ""),
            ("s < x.t", "compare", "op=<"),
        ];
        for (expr, leaf, params) in cases {
            assert_eq!(placed(expr, leaf), params, "{expr}");
        }
    }

    /// Each text form lowers to the unit its spelled-out form does: an index left out to 0, a
    /// text's `concat` to `concat` of `String(x)` of each argument, `String(x)` and `toString()`
    /// on what isn't known to be a number to a template, `.length` to the leaf of the value's
    /// type, `+` with a text to `add`, `String.raw` to the template of its text as written. A
    /// method reads what it is called on first, through the check named by the method (stage 3
    /// step 8), spelled out as `called_on(s, { name })`; a text written in place needs none.
    #[test]
    fn a_text_form_is_the_unit_of_what_it_stands_for() {
        let same = [
            ("return s.charAt()", "return s.charAt(0)"),
            ("return s.charCodeAt()", "return s.charCodeAt(0)"),
            ("return s.concat(\"-\", n)", "return concat(called_on(s, { name: \"concat\" }), \"-\", `${n}`)"),
            ("return \"a\".concat(n, \"b\")", "return `a${n}b`"),
            ("return s.toWellFormed()", "return concat(called_on(s, { name: \"toWellFormed\" }), \"\")"),
            ("return s.valueOf()", "return called_on(s, { name: \"valueOf\" })"),
            ("return String(n)", "return `${n}`"),
            ("return x.s.toString()", "return `${called_on(x.s, { name: \"toString\" })}`"),
            ("return String.fromCharCode()", "return \"\""),
            ("return String.raw`a\\n${n}`", "return `a\\\\n${n}`"),
            ("return s.length", "return text_length(called_on(s, { name: \"length\" }))"),
            ("return s.split(\",\").length", "return length(called_on(s.split(\",\"), { name: \"length\" }))"),
            ("return String(n).length", "return text_length(String(n))"),
            ("return x.xs.concat([1], 2)", "return append(extend(called_on(x.xs, { name: \"concat\" }), [1]), 2)"),
            ("let u = s\n  u += \"!\"\n  return u", "let u = s\n  u = u + \"!\"\n  return u"),
        ];
        for (form, spelled) in same {
            let (a, b) = (compiled(&text_flow(&format!("  {form}"))), compiled(&text_flow(&format!("  {spelled}"))));
            assert_eq!(hash_of(&a.doc), hash_of(&b.doc), "{form} is {spelled}");
        }
        // `+` beside a text is one `add`, its operands in order.
        let d = compiled(&text_flow("  return \"a\" + n + s")).doc;
        assert_eq!(leaves(&d).iter().filter(|l| *l == "add").count(), 1);
    }

    /// What a text form can't be read as is refused, saying what to write instead.
    #[test]
    fn the_text_forms_a_flow_lacks_are_refused() {
        let refused = |body: &str| error(&text_flow(&format!("  return {body}"))).2;
        assert!(refused("x.s.length").starts_with(".length is a text's text_length or a list's length, and this value isn't known to be either"), "{}", refused("x.s.length"));
        assert!(refused("({ a: 1 }).length").starts_with("a record's field named length is read r[\"length\"]"));
        assert!(refused("x.xs.concat(x.ys)").starts_with("concat spreads a list and adds anything else, and this could be either"));
    }

    /// A decimal leaf's result is a text, so `+` on it would join and `<` compare letter by letter:
    /// both refused, naming the leaf to use, through a `const` too; `===`, `-` and template
    /// literals stay JavaScript's (host-capabilities L4 §5.1.1).
    #[test]
    fn a_decimal_leaf_s_result_is_kept_from_plus_and_less_than() {
        let flow = |body: &str| {
            format!("import {{ action, decimal_add, decimal_compare, decimal_round, flow }} from \"holon\"\n\nflow(\"f\")\n\nexport const t = action((x) => {{\n{body}\n}})\n")
        };
        let refused = |body: &str| error(&flow(body)).2;
        assert!(refused("  return decimal_add(x.a, x.b) + x.c").starts_with("decimal_add(…) is a decimal written as text, so + would join the texts"), "{}", refused("  return decimal_add(x.a, x.b) + x.c"));
        assert!(refused("  const t = decimal_round(x.a, 2)\n  return \"=\" + x.b + t").starts_with("decimal_round(…) is a decimal written as text, so + would join"));
        assert!(refused("  return x.limit < decimal_add(x.a, x.b)").starts_with("decimal_add(…) is a decimal written as text, so < would compare it letter by letter"));
        assert!(refused("  const t = decimal_add(x.a, x.b)\n  return t >= \"100\"").contains("decimal_compare(a, b) >= 0"));
        for fine in [
            "  return decimal_compare(decimal_add(x.a, x.b), x.limit) > 0",
            "  return decimal_round(x.a, 2) === \"10.00\"",
            "  return `${decimal_add(x.a, x.b)} EUR`",
            "  return decimal_add(x.a, x.b) - 1",
            "  return x.a + x.b",
        ] {
            compiled(&flow(fine));
        }
    }

    /// A flow's own function keeps its name's calls, as JavaScript's would shadow the global;
    /// `Math.max` is the leaf whatever the flow defines.
    #[test]
    fn a_flow_s_function_shadows_a_global_and_never_math_s() {
        let src = "import { action, flow } from \"holon\"\n\nfunction max(a) {\n  return a * 2\n}\n\nfunction parseFloat(s) {\n  return s ?? 1\n}\n\nflow(\"f\")\n\nexport const t = action((x) => {\n  return { m: Math.max(x.a, 1), own: max(x.a), p: parseFloat(x.s) }\n})\n";
        let d = compiled(src).doc;
        let placed = |name: &str, composite: bool| d.nodes.iter().filter(|n| n.data.name == name && matches!(n.data.body, crate::canvas::PlacedBody::Composite { .. }) == composite).count();
        assert_eq!((placed("max", false), placed("max", true)), (1, 1), "Math.max is the leaf, max(…) the flow's function: {:?}", leaves(&d));
        assert_eq!((placed("to_number", false), placed("parseFloat", true)), (0, 1), "parseFloat is the flow's own: {:?}", leaves(&d));
    }

    /// `Math`'s and `Number`'s constants are the doubles JavaScript has.
    #[test]
    fn the_constants_are_javascript_s_doubles() {
        use std::f64::consts;
        let math = [consts::E, consts::LN_10, consts::LN_2, consts::LOG10_E, consts::LOG2_E, consts::PI, consts::FRAC_1_SQRT_2, consts::SQRT_2];
        for ((name, text), want) in ts::MATH_CONSTANTS.iter().zip(math) {
            assert_eq!(text.parse::<f64>().unwrap().to_bits(), want.to_bits(), "Math.{name}");
        }
        let number = [f64::EPSILON, 9007199254740991.0, -9007199254740991.0, f64::MAX, f64::from_bits(1)];
        for ((name, text), want) in ts::NUMBER_CONSTANTS.iter().zip(number) {
            assert_eq!(text.parse::<f64>().unwrap().to_bits(), want.to_bits(), "Number.{name}");
        }
    }

    // ── each construct, by the nodes it places ──

    /// A number naming a collection's item is its text, as JavaScript's property key is: read,
    /// written or deleted. A text key is left as it is.
    #[test]
    fn a_number_names_a_collection_item_by_its_text() {
        let d = compiled(
            r#"import { action, flow } from "holon"
import beats from "collection:beats"

flow("t")

export const t = action(() => {
  const n = 3
  const was = beats[n] ?? beats["5"]
  beats[n + 1] = was
  delete beats[4]
  return was
})
"#,
        )
        .doc;
        let names = leaves(&d);
        assert_eq!(names.iter().filter(|l| *l == "as_text").count(), 3, "{names:?}");
        let key_from = |leaf: &str| -> Vec<String> {
            d.nodes.iter().filter(|n| n.data.name == leaf).map(|n| {
                let wire = d.edges.iter().find(|w| w.target == n.id && w.target_handle.as_deref() == Some(if leaf == "collection_delete" || leaf == "collection_get" || leaf == "collection_put" { "key" } else { "" })).expect("a key wire");
                d.nodes.iter().find(|m| m.id == wire.source).unwrap().data.name.clone()
            }).collect()
        };
        assert_eq!(key_from("collection_get"), ["as_text", "const"], "the number's text, and the text as it is");
        assert_eq!((key_from("collection_put"), key_from("collection_delete")), (vec!["as_text".to_string()], vec!["as_text".to_string()]));
    }

    #[test]
    fn literals_and_interpolation() {
        let d = compiled(
            r#"import { action, flow } from "holon"

flow("t")

export const t = action(() => {
  const x = 1
  const z = "t"
  const w = true
  const s = `Hello, ${z}!`
  return [x, z, w, s]
})
"#,
        )
        .doc;
        assert_eq!(leaves(&d), ["action", "const", "const", "const", "const", "as_text", "const", "concat", "list", "respond"]);
        assert_eq!(d.nodes[3].param("type"), "Boolean");
        let from = |i: usize| -> Vec<usize> { d.edges.iter().filter(|w| w.target == d.nodes[i].id).map(|w| d.nodes.iter().position(|n| n.id == w.source).unwrap()).collect() };
        assert_eq!((from(5), from(7)), (vec![2], vec![4, 5, 6]), "z into as_text, and the three pieces into concat");
        // One part alone is just as_text; text alone is a const.
        let one = compiled("import { action, flow } from \"holon\"\n\nflow(\"t\")\n\nexport const t = action(() => {\n  const x = 1\n  return `${x}`\n})\n").doc;
        assert_eq!(leaves(&one), ["action", "const", "as_text", "respond"]);
        let plain = compiled("import { action, flow } from \"holon\"\n\nflow(\"t\")\n\nexport const t = action(() => `plain`)\n").doc;
        assert_eq!(leaves(&plain), ["action", "const", "respond"]);
        // A duration, where one is asked for, is its seconds.
        let waits = compiled(
            r#"import { action, event, flow } from "holon"

flow("t")

export const t = action(async () => {
  const paid = await event("paid", { expires: "5m" })
  return paid
})
"#,
        )
        .doc;
        assert_eq!((waits.nodes[1].data.name.as_str(), waits.nodes[1].param("expires")), ("await", "300"));
    }

    #[test]
    fn records_lists_and_fields() {
        let d = compiled(
            r#"import { action, flow } from "holon"

flow("t")

export const t = action(() => {
  const r = { a: 1, "b c": 2 }
  const q = { ...r, d: 3 }
  const f = q.d
  const l = [1, 2, 3]
  const e = []
  const o = [1]
  return [f, l, e, o]
})
"#,
        )
        .doc;
        // `q.d` reads a record the text builds, always there: it can't fail (stage 3 step 4), so
        // nothing ends at an `uncaught`.
        assert_eq!(
            leaves(&d),
            ["action", "record", "const", "with_field", "const", "with_field", "const", "with_field", "field", "const", "const", "const", "list", "const", "const", "const", "append", "list", "respond"]
        );
        assert_eq!(d.nodes[8].param("missing"), "nothing");
        assert_eq!(d.nodes[5].param("name"), "b c");
        assert_eq!(d.nodes[12].data.inputs.len(), 3);
        assert_eq!(d.nodes[13].param("type"), "Json");
    }

    #[test]
    fn operators_lower_to_their_leaves_and_chains_flatten_unless_parenthesised() {
        let d = compiled(
            r#"import { action, flow } from "holon"

flow("t")

export const ops = action(() => {
  const a = 1
  const b = 2
  const c = 3
  const s = a + b + c
  const t = (a + b) + c
  const u = a - b
  const v = a < b
  const w = a == b
  const x = a != b
  const y = !w
  const z = a && b || c
  return [s, t, u, v, x, y, z]
})
"#,
        )
        .doc;
        let names = leaves(&d);
        assert_eq!(&names[4..15], ["add", "add", "add", "subtract", "compare", "strict_equals", "strict_equals", "not", "not", "and", "or"]);
        // Each beside the trigger it is reached by (a calculation that can fail, stage 3 step 6).
        let sides = |n: usize| d.nodes[n].data.inputs.iter().filter(|p| p.name != TRIGGER).count();
        assert_eq!(sides(4), 3, "a + b + c is one add with three inputs");
        assert_eq!(sides(6), 2, "(a + b) + c is two");
        assert_eq!(d.nodes[8].param("op"), "<");
    }

    #[test]
    fn fallbacks_guards_and_if() {
        let d = compiled(
            r#"import { action, flow } from "holon"

flow("t")

export const t = action(() => {
  const a = 1
  const b = 2
  const c = true
  const x = a ?? 0
  const y = a ?? b
  const z = c ? a : undefined
  const v = c ? a : b
  const u = c ? a : "none"
  const j = a ?? { k: [1, "x"] }
  return [x, y, z, v, u, j]
})
"#,
        )
        .doc;
        let names = leaves(&d);
        // `c ? a : b` is `guard(c, a) ?? guard(!(c ?? false), b)`, a literal `b` too.
        let ternary = ["guard", "default", "not", "guard", "coalesce"];
        assert_eq!(&names[4..7], ["default", "coalesce", "guard"]);
        assert_eq!(&names[7..12], ternary);
        assert_eq!(&names[12..18], ["guard", "default", "not", "const", "guard", "coalesce"]);
        assert_eq!(names[18], "default");
        assert_eq!((d.nodes[4].param("type"), d.nodes[4].param("value")), ("Number", "0"));
        assert_eq!((d.nodes[8].param("type"), d.nodes[8].param("value")), ("Boolean", "false"));
        assert_eq!((d.nodes[15].param("type"), d.nodes[15].param("value")), ("Text", "none"));
        assert_eq!((d.nodes[18].param("type"), d.nodes[18].param("value")), ("Json", "{\"k\":[1,\"x\"]}"));
    }

    #[test]
    fn calls_with_named_inputs_params_and_variadics() {
        let d = compiled(
            r#"import { action, concat, flow, hmac_sha256 } from "holon"

flow("t")

export const t = action(() => {
  const a = "x"
  const b = "y"
  const c = concat(a, b, a)
  const h = hmac_sha256(a, b, { encoding: "base64" })
  return [c, h]
})
"#,
        )
        .doc;
        assert_eq!(leaves(&d), ["action", "const", "const", "concat", "hmac_sha256", "list", "respond"]);
        assert_eq!(d.nodes[3].data.inputs.len(), 3);
        assert_eq!(d.nodes[4].param("encoding"), "base64");
        // Named inputs, optional ones left out, a zero-input leaf's positional params.
        let d = compiled(
            r#"import { action, flow, resume_token } from "holon"
import notes from "collection:notes"
import h from "host:h.example"

flow("t")

export const calls = action(async () => {
  const n = notes.list({ after: "a", limit: 5 })
  const t = resume_token("paid")
  const q = await h.get("/p")
  return [n, t, q]
})
"#,
        )
        .doc;
        // A request can fail (S2 3a): outside a try, its failure is the run's (`uncaught`). So
        // can the listing (S2 4): the lines below it are tied past it (`has_value`, `not`,
        // `guard`), and the run's failure is the first of the two (`coalesce`).
        assert_eq!(leaves(&d), ["action", "const", "collection_list", "resume_token", "const", "http_request", "list", "respond", "has_value", "not", "guard", "coalesce", "uncaught"]);
        assert_eq!(d.nodes[2].param("limit"), "5");
        assert_eq!(d.nodes[3].param("await"), "paid");
        assert_eq!((d.nodes[5].param("method"), d.nodes[5].param("host")), ("GET", "h.example"));
        let wired = |i: usize| -> Vec<&str> { d.edges.iter().filter(|w| w.target == d.nodes[i].id).map(|w| w.input()).collect() };
        // The listing takes a trigger since S2 4 (a read is tied where its line is reached).
        assert_eq!((wired(2), wired(5)), (vec!["after", TRIGGER], vec!["path", TRIGGER]), "the optional inputs are left out");
    }

    #[test]
    fn nouns_and_writes_are_one_leaf_each() {
        let d = compiled(
            r#"import { action, flow } from "holon"
import tok from "secret:tok"
import state from "state"
import notes from "collection:notes"
import { now } from "holon:clock"
import { random } from "holon:random"

flow("t")

export const t = action(() => {
  const k = "key"
  const x = tok
  const y = state.beats
  const z = now
  const r = random
  const g = notes[k]
  state.saved = y
  notes[k] = x
  delete notes[k]
  const p = notes.put(k, x)
  state.other = x
  return [z, r, g]
})
"#,
        )
        .doc;
        // The collection's read can fail (S2 4): the lines below it are tied past it
        // (`has_value`, `not`, `guard`), and outside a try its failure is the run's (`uncaught`).
        assert_eq!(
            leaves(&d),
            ["action", "const", "secret", "store_read", "clock", "random", "collection_get", "store_write", "collection_put", "collection_delete", "collection_put", "store_write", "list", "respond", "has_value", "not", "guard", "uncaught"]
        );
        assert_eq!(d.nodes[2].param("name"), "tok");
        assert_eq!(d.nodes[7].param("key"), "saved");
        assert_eq!(d.nodes[11].param("key"), "other");
    }

    #[test]
    fn a_multi_output_value_selects_an_output_by_name_else_a_field() {
        let d = compiled(
            r#"import { flow, route } from "holon"

flow("f", { deployment: { port: 8000 } })

route.get("/x", (req) => {
  const a = req.params
  const b = req.params.id
  const c = req.path
  const d = req.request.body
  return d
})
"#,
        )
        .doc;
        assert_eq!(leaves(&d), ["request", "field", "field", "field", "respond"]);
        let fields: Vec<&str> = d.nodes[1..4].iter().map(|n| n.param("name")).collect();
        assert_eq!(fields, ["id", "path", "body"]);
        let from_params = d.edges.iter().filter(|w| w.output() == "params").count();
        assert_eq!(from_params, 1);
    }

    /// Each route's answer, its body as text, for a GET of its path: the flow compiled from its
    /// text and its endpoints run through core's `eval`.
    pub(crate) fn bodies(src: &str) -> Vec<(String, String)> {
        use holon_core::{eval, Value};
        use std::collections::BTreeMap;
        let lowered = ts::compile(src).unwrap_or_else(|e| panic!("{e}"));
        let mut store = MapResolver::new();
        text::restore(&lowered.doc, &mut store, &Names::new());
        let port = lowered.doc.server.as_ref().map(|x| x.port.clone()).unwrap_or_default();
        let server = derive_server(&lowered.doc.nodes, &lowered.doc.edges, &mut store, &port, lowered.doc.unit_settings());
        let text = |s: &str| Value::Text(s.into());
        server
            .endpoints
            .iter()
            .map(|e| {
                let unit = store.resolve(&parse_hash(&e.hash).unwrap()).unwrap();
                let request = Value::Record(BTreeMap::from([
                    ("method".to_string(), text(&e.method)),
                    ("path".to_string(), text(&e.path)),
                    ("params".to_string(), Value::Record(BTreeMap::new())),
                    ("query".to_string(), Value::Record(BTreeMap::new())),
                    ("headers".to_string(), Value::Record(BTreeMap::new())),
                    ("body".to_string(), text("")),
                ]));
                let out = eval(unit, &[Some(request)], &store).into_vec();
                // The answer's body, as the server writes it: a text as itself, a value as JSON.
                let body = match out.first() {
                    Some(Some(Value::Record(r))) if !r.contains_key("error") => match r.get("body") {
                        Some(Value::Text(t)) => t.clone(),
                        Some(v) => holon_core::stringify_json(v).unwrap_or_default(),
                        None => String::new(),
                    },
                    other => format!("{other:?}"),
                };
                (e.path.clone(), body)
            })
            .collect()
    }

    /// A function returning `{ a, b }` lowers to one output per key; read whole, it is the
    /// record, as JavaScript reads it: answered, passed on, mapped and folded. Picked by key, it
    /// is that output.
    #[test]
    fn a_function_returning_a_record_is_the_record_when_read_whole() {
        let src = r#"import { flow, route } from "holon"

flow("f", { deployment: { port: 8000 } })

function pair(p) {
  return { a: `<${p}>`, b: 1 }
}

function step(acc, x) {
  return { n: acc.n + 1, sum: acc.sum + x }
}

route.get("/whole", (req) => pair("w"))
route.get("/passed", (req) => JSON.stringify(pair("p")))
route.get("/mapped", (req) => ["x", "y"].map(pair))
route.get("/folded", (req) => [1, 2, 3].reduce(step, { n: 0, sum: 0 }))
route.get("/picked", (req) => `${pair("k").a}!`)
"#;
        let got: BTreeMap<String, String> = bodies(src).into_iter().collect();
        assert_eq!(got["/whole"], r#"{"a":"<w>","b":1}"#);
        assert_eq!(got["/passed"], r#"{"a":"<p>","b":1}"#);
        assert_eq!(got["/mapped"], r#"[{"a":"<x>","b":1},{"a":"<y>","b":1}]"#);
        assert_eq!(got["/folded"], r#"{"n":3,"sum":6}"#);
        assert_eq!(got["/picked"], "<k>!");
    }

    /// A method reads what it is called on first, as JavaScript reads `x.m` before it calls it
    /// (stage 3 step 8, the owner 2026-12-24: "A step of its own"): a `called_on` step named by
    /// the method, its `missing` `fail` for `x.m()` and `nothing` for `x?.m()`, and what follows
    /// a `?.` in the chain read only where `x` is. None is placed on what is always there (a text
    /// or a list written in place, `String(x)`, a template, a record) or on a list copied in
    /// place, `[...xs]`, which JavaScript makes before it reads the method.
    #[test]
    fn a_method_reads_what_it_is_called_on_through_a_check() {
        let checks = |body: &str| -> Vec<(String, String)> {
            let d = compiled(&format!("import {{ action, flow }} from \"holon\"\n\nflow(\"t\")\n\nexport const t = action((x) => {{\n{body}\n}})\n")).doc;
            let param = |n: &crate::canvas::Node, p: &str| crate::wire::frozen_value(&n.data.params, p).unwrap_or_default().to_string();
            d.nodes.iter().filter(|n| n.data.name == "called_on").map(|n| (param(n, "name"), param(n, "missing"))).collect()
        };
        let check = |name: &str, missing: &str| (name.to_string(), missing.to_string());
        assert_eq!(checks("  return x.s.toUpperCase()"), [check("toUpperCase", "fail")]);
        assert_eq!(checks("  return x.s?.toUpperCase()"), [check("toUpperCase", "nothing")]);
        // Each method of a chain reads what the one before it gave, which may be nothing (a
        // `find` that finds none): `?.` once, and the rest of the chain only where it read one.
        assert_eq!(checks("  return x.s.split(\",\").length"), [check("split", "fail"), check("length", "fail")]);
        assert_eq!(checks("  return x.s?.trim().split(\",\")"), [check("trim", "nothing"), check("split", "fail")]);
        for there in ["  return \"ab\".toUpperCase()", "  return String(x.n).length", "  return `${x.s}!`.trim()", "  return [1, 2].map((v) => v * 2)", "  return [...x.xs].toSorted()"] {
            assert_eq!(checks(there), [], "{there}");
        }
        // What a text's `concat` gives is a text, always: its `length` reads it without one.
        assert_eq!(checks("  const s = x.s.trim()\n  return s.concat(\"!\").length"), [check("trim", "fail"), check("concat", "fail")]);
        // A route's raw body is a text, empty or not (the host's request record): none on it; a
        // field of what it parses to may be missing.
        let route = |body: &str| {
            let d = compiled(&format!("import {{ flow, route }} from \"holon\"\n\nflow(\"t\", {{ deployment: {{ port: 8000 }} }})\n\nroute.post(\"/t\", (req) => {body})\n")).doc;
            d.nodes.iter().filter(|n| n.data.name == "called_on").count()
        };
        assert_eq!(route("req.body.trim()"), 0, "the raw body");
        assert_eq!(route("req.json.s.trim()"), 1, "a field of the parsed body");
    }

    /// What the check does, run: a method on a missing value fails, and a route outside a `try`
    /// answers 500 with the words; `?.` gives nothing; inside a `try` the catch answers, also
    /// where the check sits in an `if` below a line that failed (its condition isn't read, as
    /// JavaScript's isn't: the block's own test is read first).
    #[test]
    fn a_method_on_a_missing_value_fails_as_javascript_throws() {
        let src = r#"import { flow, route } from "holon"

flow("f", { deployment: { port: 8000 } })

route.get("/upper", (req) => req.query.s.toUpperCase())
route.get("/null", (req) => JSON.parse("null").trim())
route.get("/opt", (req) => req.query.s?.toUpperCase() ?? "none")
route.get("/chain", (req) => req.query.s?.split(",").length ?? 0)
route.get("/caught", (req) => {
  try {
    const c = req.query.c
    const id = `${c.iss}`
    if (!c.scope.includes("w")) {
      return 403
    }
    return id
  } catch {
    return 401
  }
})
"#;
        let got: BTreeMap<String, String> = bodies(src).into_iter().collect();
        // (The body of the 500 answer: [`bodies`] writes the body alone.)
        assert_eq!(got["/upper"], r#"{"error":"cannot read \"toUpperCase\" of nothing"}"#);
        assert_eq!(got["/null"], r#"{"error":"cannot read \"trim\" of null"}"#);
        assert_eq!(got["/opt"], "none");
        assert_eq!(got["/chain"], "0");
        assert_eq!(got["/caught"], "401");
    }

    /// A key named like a binding of the body reads the binding in every field after it, not the
    /// output it names: `{ total: total * 2, again: total }` is `{ total: 4, again: 2 }`.
    #[test]
    fn a_returned_key_named_like_a_binding_hides_it_from_no_other_field() {
        let src = r#"import { flow, route } from "holon"

flow("f", { deployment: { port: 8000 } })

function doubled(x) {
  const total = x + 1
  return { total: total * 2, again: total, and: `${total}!` }
}

function kept(x) {
  const total = x + 1
  return { again: total, total }
}

route.get("/doubled", (req) => doubled(1))
route.get("/kept", (req) => kept(1))
"#;
        let got: BTreeMap<String, String> = bodies(src).into_iter().collect();
        assert_eq!(got["/doubled"], r#"{"again":2,"and":"2!","total":4}"#);
        assert_eq!(got["/kept"], r#"{"again":2,"total":2}"#);
    }

    #[test]
    fn holons_lambdas_and_their_errors() {
        let d = compiled(
            r#"import { action, flow } from "holon"

flow("h")

function twice(n) {
  const o = n + n
  return o
}

function total(xs) {
  const amount = xs.reduce((acc, p) => acc + p, 0)
  return amount
}

export const t = action(() => {
  const x = twice(1)
  const y = [1, 2].map(twice)
  return [x, y]
})
"#,
        )
        .doc;
        // `n + n` can fail (stage 3 step 6), and so can `twice`: the line below its call is past
        // it, and the action's failure is the first of the two calls' (`uncaught`).
        assert_eq!(leaves(&d), ["action", "const", "twice", "const", "const", "list", "map", "list", "respond", "has_value", "not", "guard", "coalesce", "uncaught"]);
        // The document's units are the closure: the composites and the leaves inside them.
        let unhex = |s: &str| (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect::<Vec<u8>>();
        let composites = d
            .units
            .as_ref()
            .unwrap()
            .iter()
            .filter(|h| matches!(holon_core::decode_preimage(&unhex(h)).unwrap().body, holon_core::UnitBody::Composite { .. }))
            .count();
        assert_eq!(composites, 3, "twice, the reduce's function, total");
        // `n + n` uses the input twice: one add with its two inputs fed by one shared pass-through.
        // (And the trigger it is reached by, a function whose step can fail, stage 3 step 6.)
        let twice = &d.nodes[2];
        assert_eq!(twice.data.inputs.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["n", TRIGGER]);
        assert_eq!(d.nodes[6].param("fn").len(), 64);
        // A port may be named after a leaf or `out`.
        let named = compiled(
            r#"import { action, flow, text_length } from "holon"

flow("h")

function h(text) {
  return { out: text.toUpperCase(), sum: text_length(text) }
}

export const t = action(() => h("a"))
"#,
        )
        .doc;
        let h = named.nodes.iter().find(|n| n.data.name == "h").unwrap();
        let ports = |ps: &[crate::wire::WPort]| ps.iter().map(|p| p.name.clone()).collect::<Vec<_>>();
        // (And the trigger it is reached by and its failure: `text.toUpperCase()` reads `text`
        // through a check, which fails on a missing one, stage 3 step 8.)
        assert_eq!((ports(&h.data.inputs), ports(&h.data.outputs)), (vec!["text".to_string(), TRIGGER.to_string()], vec!["out".to_string(), "sum".to_string(), holon_core::FAILED.to_string()]));
        assert_eq!(
            error(
                r#"import { action, flow } from "holon"

flow("h")

function h(a) {
  return a
}

export const t = action(() => h(1))
"#
            ),
            (6, 10, "an output can't be an input passed straight through: put a node between".into())
        );
        assert_eq!(
            error(
                r#"import { action, flow } from "holon"

flow("h")

function h(a, b) {
  return a + 1
}

export const t = action(() => h(1, 2))
"#
            ),
            (5, 15, "the input \"b\" is never used".into())
        );
        // A function's body sees what its function sees, and nothing beyond it.
        assert_eq!(
            error(
                r#"import { flow, route } from "holon"

flow("h", { deployment: { port: 8000 } })

route.get("/a", (req) => h([1]))

function h(a) {
  return a.map((p) => p + req)
}
"#
            ),
            (8, 27, "unknown name \"req\"".into())
        );
        assert_eq!(
            error(
                r#"import { action, flow } from "holon"

flow("h")

function h(a) {
  return h(a)
}

export const t = action(() => h(1))
"#
            ),
            (6, 10, "the function \"h\" calls itself: a function can't contain itself".into())
        );
        assert_eq!(
            error(
                r#"import { action, flow } from "holon"

flow("h")

function h(a) {
  return a + 1
}

export const t = action(() => h(1, 2))
"#
            ),
            (9, 36, "\"h\" takes 1 inputs".into())
        );
    }

    /// A name a function uses from around it is an input of the function after its parameters,
    /// and `map` (or `reduce`) passes it after the item, wired from where the name is bound.
    #[test]
    fn a_function_takes_what_it_uses_from_around_it_as_inputs() {
        let d = compiled(
            r#"import { flow, route } from "holon"

flow("f", { deployment: { port: 8000 } })

route.post("/v", (req) => {
  const r = req.json
  return Object.keys(r).map((k) => r[k])
})
"#,
        )
        .doc;
        let map = d.nodes.iter().find(|n| n.data.name == "map").unwrap();
        // `r[k]` fails where `r` is missing (stage 3 step 4): a list's method whose function can
        // fail takes its trigger (S2 3).
        assert_eq!(map.data.inputs.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["list", "in2", TRIGGER]);
        assert_eq!(map.data.inputs[1].ty, WType::Any, "an extra input is whatever the function takes");
        let into = |node: &str, port: &str| d.edges.iter().find(|w| w.target == node && w.target_handle.as_deref() == Some(port)).map(|w| (w.source.clone(), w.source_handle.clone()));
        let keys = d.nodes.iter().find(|n| n.data.name == "keys").unwrap();
        assert!(into(&map.id, "in2").is_some());
        assert_eq!(into(&map.id, "in2"), into(&keys.id, "record"), "r, from where it is bound");
        // The function: (k, r) -> r[k], a unit of its own, the same however often it is written.
        let same = compiled(
            r#"import { flow, route } from "holon"

flow("f", { deployment: { port: 8000 } })

route.post("/v", (req) => {
  const r = req.json
  const a = Object.keys(r).map((k) => r[k])
  const b = Object.keys(r).map((k) => r[k])
  return [a, b]
})
"#,
        )
        .doc;
        let fns: Vec<&str> = same.nodes.iter().filter(|n| n.data.name == "map").map(|n| n.param("fn")).collect();
        assert_eq!(fns[0], fns[1]);
        assert_eq!(fns[0], map.param("fn"));
        // reduce passes them after the result so far and the item; a function's input is
        // captured too, and a top-level constant is lowered inside.
        compiled(
            r#"import { flow, route } from "holon"

flow("f", { deployment: { port: 8000 } })

const rate = 3

function h(xs, k) {
  return xs.reduce((acc, p) => acc + p * k * rate, 0)
}

route.get("/a", () => h([1, 2], 2))
"#,
        );
        // Nested: the inner function's capture passes through the outer one.
        compiled(
            r#"import { flow, route } from "holon"

flow("f", { deployment: { port: 8000 } })

route.post("/v", (req) => {
  const n = req.json.n
  return req.json.rows.map((row) => row.map((x) => x * n))
})
"#,
        );
    }

    /// A function given the wrong number of inputs is said at the function, counting what the
    /// call gives it.
    #[test]
    fn a_function_of_the_wrong_arity_is_said() {
        // One written in place: the reader says it. map takes an index after the item, read
        // through the list's name; the others take none.
        let in_place = |call: &str| error(&format!("import {{ action, flow }} from \"holon\"\n\nflow(\"h\")\n\nexport const t = action(() => {call})\n"));
        assert_eq!(in_place("[1].map((a, b, c) => a + b + c)"), (5, 39, "map's function takes the item and its index: (x) => …, (x, i) => …; the list isn't passed, as it has a name".into()));
        assert_eq!(in_place("[1].map((a, b) => a + b)"), (5, 31, "map with an index, (x, i) => …, reads the list by index: name it first, const xs = …, and map that".into()));
        assert_eq!(in_place("[1].filter((a, b) => a)"), (5, 42, "filter's function takes the item: (x) => …; an index isn't passed".into()));
        assert_eq!(in_place("[1].toSorted((a, b, c) => a)"), (5, 44, "toSorted's function takes the two items it compares: (a, b) => …".into()));
        let by_name = |call: &str| {
            error(&format!("import {{ action, flow }} from \"holon\"\n\nflow(\"h\")\n\nfunction h(a, b, c) {{\n  return a + b + c\n}}\n\nexport const t = action(() => {call})\n"))
        };
        assert_eq!(by_name("[1].map(h)"), (9, 39, "\"map\" gives its function 1 inputs (the item); this one takes 3".into()));
        assert_eq!(by_name("[1].reduce(h, 0)"), (9, 42, "\"fold\" gives its function 2 inputs (the result so far and the item); this one takes 3".into()));
        assert_eq!(by_name("[1].toSorted(h)"), (9, 44, "\"sort_by\" gives its function 2 inputs (the two items it compares); this one takes 3".into()));
        assert_eq!(by_name("[1].find(h)"), (9, 40, "\"find\" gives its function 1 inputs (the item); this one takes 3".into()));
    }

    #[test]
    fn a_holons_effect_statements_leave_as_outputs() {
        let d = compiled(
            r#"import { action, flow } from "holon"
import state from "state"
import posts from "collection:posts"

flow("h")

function keep(k, v) {
  posts[k] = v
  state.last = k
  const receipt = "ok"
  return receipt
}

export const t = action(() => keep("a", 1))
"#,
        )
        .doc;
        let keep = d.nodes.iter().find(|n| n.data.name == "keep").unwrap();
        let outs: Vec<&str> = keep.data.outputs.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(outs, ["receipt", "put", "write"]);
    }

    /// A route's sinks are tied to its request; `if (x !== undefined)` ties a statement's to x
    /// instead; a function's to its own trigger, an input it gets last, which the block placing
    /// it ties.
    #[test]
    fn sinks_are_tied_to_their_block_or_to_what_after_names() {
        let src = r#"import { flow, route } from "holon"
import state from "state"
import c from "collection:c"

flow("f", { deployment: { port: 8000 } })

function keep(v) {
  state.seen = v
  return "ok"
}

route.post("/v/:id", (req) => {
  const id = req.params.id
  const put = c.put(id, 1)
  if (put !== undefined) state.last = id
  keep(id)
  return id
})
"#;
        let d = compiled(src).doc;
        let node = |id: &str| d.nodes.iter().find(|n| n.id == id).unwrap();
        let tie = |leaf: &str| {
            let n = d.nodes.iter().find(|n| n.data.name == leaf).unwrap();
            let w = d.edges.iter().find(|w| w.target == n.id && w.input() == TRIGGER).unwrap_or_else(|| panic!("{leaf} is tied"));
            (node(&w.source).data.name.clone(), w.output().to_string())
        };
        assert_eq!(tie("collection_put"), ("request".into(), "request".into()));
        assert_eq!(tie("store_write"), ("collection_put".into(), "out".into()), "after put");
        assert_eq!(tie("keep"), ("request".into(), "request".into()), "the placed function");
        let keep = d.nodes.iter().find(|n| n.data.name == "keep").unwrap();
        assert_eq!(keep.data.inputs.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["v", TRIGGER]);
        // One that declares its trigger uses it; a function with no sink takes none.
        let d = compiled(
            r#"import { action, flow } from "holon"
import state from "state"

flow("f")

function keep(v, trigger) {
  state.last = v
  return "ok"
}

function twice(n) {
  return n * 2
}

export const t = action(() => {
  keep(twice(1))
})
"#,
        )
        .doc;
        let ins = |name: &str| d.nodes.iter().find(|n| n.data.name == name).unwrap().data.inputs.iter().map(|p| p.name.clone()).collect::<Vec<_>>();
        assert_eq!(ins("keep"), ["v", TRIGGER]);
        // `n * 2` can fail (stage 3 step 6): `twice` is reached, as a function that can fail is.
        assert_eq!(ins("twice"), ["n", TRIGGER]);
        // A tie on a statement with nothing to tie is said.
        let e = error(
            r#"import { flow, route } from "holon"

flow("f", { deployment: { port: 8000 } })

route.get("/a", (req) => {
  let n
  if (req !== undefined) n = 1
  return n
})
"#,
        );
        assert_eq!((e.0, e.1), (7, 7));
        assert!(e.2.contains("this statement makes none"), "{}", e.2);
    }

    /// `import { charge } from "flow:billing"` names a flow whose actions this one runs:
    /// `await charge(x)` is a `flow_call{flow, action}` tied to the block's trigger as any sink
    /// is, which asks for `RunsAction("billing/charge")` (docs/L4s/triggers-L4.md §9, slice 6).
    #[test]
    fn calls_run_another_flows_action_tied_to_the_block() {
        let d = compiled(
            r#"import { flow, route } from "holon"
import { charge } from "flow:billing-v2"

flow("f", { deployment: { port: 8000 } })

route.post("/p", async (req) => {
  const r = await charge({ amount: req.json.total })
  return r.answer
})
"#,
        )
        .doc;
        let call = d.nodes.iter().find(|n| n.data.name == "flow_call").expect("the call");
        assert_eq!((call.param("flow"), call.param("action")), ("billing-v2", "charge"));
        let request = d.nodes.iter().find(|n| n.is_template("request")).unwrap();
        // `req.json.total` fails where the body isn't JSON (stage 3 step 4): the call is tied to
        // the request, though it reads none of it, held past that read.
        let into = |id: &str, input: &str| d.edges.iter().find(|w| w.target == id && w.input() == input).map(|w| w.source.clone());
        let hold = into(&call.id, TRIGGER).expect("the call is tied");
        let total = d.nodes.iter().find(|n| n.data.name == "field" && n.param("name") == "total").expect("req.json.total");
        let failed = into(&hold, "cond").and_then(|not| into(&not, "v")).and_then(|has| into(&has, "value"));
        assert_eq!(failed, Some(total.id.clone()), "held past the read's failure");
        assert_eq!(into(&hold, "value"), Some(request.id.clone()), "tied to the request, though it reads none of it");
        // Nothing sent is `{}`; `if (x !== undefined)` ties a call to a value, and a lone call is
        // a statement.
        let d = compiled(
            r#"import { flow, route, status } from "holon"
import c from "collection:c"
import { reset } from "flow:billing"

flow("f", { deployment: { port: 8000 } })

route.post("/p", async (req) => {
  const found = c[req.body]
  if (found !== undefined) await reset()
  return status(204)
})
"#,
        )
        .doc;
        let call = d.nodes.iter().find(|n| n.data.name == "flow_call").unwrap();
        assert!(!d.edges.iter().any(|w| w.target == call.id && w.input() == "input"), "no input wired");
        let found = d.nodes.iter().find(|n| n.data.name == "collection_get").unwrap();
        // Tied to the lookup's value alone, though the lookup can fail (S2 4): where it failed
        // it gave no value, so nothing more holds the call (`needs_the_last_step`).
        assert!(d.edges.iter().any(|w| w.target == call.id && w.input() == TRIGGER && w.source == found.id), "after the lookup");
        // A flow whose slug is already a name, an action used bare, sent two values.
        assert_eq!(
            error("import { flow, route } from \"holon\"\nimport { charge } from \"flow:route\"\n\nflow(\"f\", { deployment: { port: 8000 } })\n\nroute.post(\"/a\", async (req) => await charge(req.json))\n"),
            (2, 1, "\"route\" is already a name here (a keyword, a leaf, a function or something imported): a flow called by it can't be named so".into())
        );
        let called = |answer: &str| error(&format!("import {{ flow, route }} from \"holon\"\nimport {{ go }} from \"flow:a\"\n\nflow(\"f\", {{ deployment: {{ port: 8000 }} }})\n\nroute.get(\"/a\", async () => {answer})\n"));
        assert_eq!(called("go"), (6, 29, "an action is called: go(input) runs go".into()));
        assert_eq!(called("await go(1, 2)"), (6, 29, "an action is sent one value: go({ … }), a record for more".into()));
        // `calls` is a name like any.
        compiled("import { flow, route } from \"holon\"\n\nflow(\"f\", { deployment: { port: 8000 } })\n\nroute.get(\"/a\", (req) => {\n  const calls = 1\n  return calls + req.query.n\n})\n");
    }

    /// A block whose only work is calls (a request, another flow's action) is a handler: a call is
    /// made for what it does, whatever it answers, read or not, bound or a statement. A route or
    /// action of calls alone answers 204, as one that writes does: never with a call's answer.
    #[test]
    fn a_block_of_calls_alone_is_a_handler() {
        let mut store = MapResolver::new();
        let mut server = |src: &str| {
            let d = compiled(src).doc;
            let server = crate::flow::derive_server(&d.nodes, &d.edges, &mut store, "8080", d.unit_settings());
            assert_eq!(server.errors, Vec::<String>::new(), "{src}");
            let answers: Vec<String> = d.nodes.iter().filter(|n| n.is_template("respond")).map(|n| n.param("status").to_string()).collect();
            (server, answers)
        };
        let (s, _) = server(
            r#"import { every, flow } from "holon"
import { reset } from "flow:billing"

flow("f")

every("1h", async () => {
  await reset()
})
"#,
        );
        assert_eq!(s.clocks.iter().map(|c| c.label.as_str()).collect::<Vec<_>>(), vec!["every 1h"]);
        let (s, answers) = server(
            r#"import { action, flow } from "holon"
import { charge } from "flow:billing"

flow("f")

export const run = action(async (input) => {
  const r = await charge(input)
  return r
})
"#,
        );
        assert_eq!((s.actions.len(), answers), (1, vec!["200".to_string()]));
        // A heartbeat, a call as a statement or bound and read by nothing.
        let (s, _) = server(
            r#"import { every, flow } from "holon"
import hooks from "host:hooks.example.com"

flow("f")

every("1h", async () => {
  await hooks.post("/beat", { body: "alive" })
})
"#,
        );
        assert_eq!(s.clocks.len(), 1);
        let (s, _) = server(
            r#"import { every, flow } from "holon"
import hooks from "host:hooks.example.com"

flow("f")

every("1h", async () => {
  const sent = await hooks.post("/beat", { body: "alive" })
})
"#,
        );
        assert_eq!(s.clocks.len(), 1);
        // A route or an action of calls alone answers 204; one that also writes answers by it.
        let (s, answers) = server(
            r#"import { flow, route } from "holon"
import hooks from "host:hooks.example.com"

flow("f", { deployment: { port: 8000 } })

route.post("/hook", async (req) => {
  await hooks.post("/a", { body: req.body })
})
"#,
        );
        assert_eq!((s.endpoints.len(), answers), (1, vec!["204".to_string()]));
        let (s, answers) = server(
            r#"import { action, flow } from "holon"
import hooks from "host:hooks.example.com"
import { reset } from "flow:billing"

flow("f")

export const notify = action(async (input) => {
  const sent = await hooks.post("/a", { body: input })
  await reset()
})
"#,
        );
        assert_eq!((s.actions.len(), answers), (1, vec!["204".to_string()]));
        let (s, answers) = server(
            r#"import { flow, route } from "holon"
import c from "collection:c"
import hooks from "host:hooks.example.com"

flow("f", { deployment: { port: 8000 } })

route.post("/hook", async (req) => {
  await hooks.post("/a", { body: req.body })
  c["last"] = req.body
})
"#,
        );
        assert_eq!((s.endpoints.len(), answers), (1, vec![]));
        // The same request twice is two requests, each kept apart by where it goes.
        let (s, _) = server(
            r#"import { flow, route } from "holon"
import hooks from "host:hooks.example.com"

flow("f", { deployment: { port: 8000 } })

route.post("/hook", async (req) => {
  const a = await hooks.post("/a", { body: req.body })
  const b = await hooks.post("/a", { body: req.body })
  return "ok"
})
"#,
        );
        assert_eq!(s.endpoints.len(), 1);
    }

    /// `await approval(…)` is an `approval` node, who decides it a frozen param, its steps (one
    /// person when left out); it waits in an action, never a route, and no route resumes it.
    #[test]
    fn an_approval_waits_for_people_in_an_action() {
        let src = |body: &str, route: &str| {
            format!(
                "import {{ action, approval, flow, route }} from \"holon\"\n\nflow(\"f\", {{ deployment: {{ port: 8080 }} }})\n\nroute.post(\"/a\", (req) => pay(req.json))\n{route}\nexport const pay = action(async (order) => {{\n{body}\n  return d.approved\n}})\n"
            )
        };
        let node = |body: &str| {
            let doc = compiled(&src(body, "")).doc;
            let n = doc.nodes.iter().find(|n| n.data.name == "approval").expect("an approval").clone();
            (n.param("name").to_string(), n.param("expires").to_string(), n.param("steps").to_string())
        };
        assert_eq!(node("  const d = await approval(\"payout\", { expires: \"1d\", people: 2 })"), ("payout".into(), "86400".into(), "person*2".into()));
        assert_eq!(node("  const d = await approval(\"payout\")"), ("payout".into(), "604800".into(), "person".into()));
        let refused = |body: &str| ts::compile(&src(body, "")).unwrap_err().message;
        for people in ["0", "6", "1.5", "\"2\""] {
            assert!(refused(&format!("  const d = await approval(\"payout\", {{ people: {people} }})")).starts_with("people is how many different people approve"), "{people}");
        }
        assert!(refused("  const d = await approval(\"payout\", { who: \"ada\" })").contains("approval's options are expires, people, steps, order and shows, not \"who\""));
        let event = src("  const d = await event(\"paid\", { people: 2 })", "").replace("approval, flow", "approval, event, flow");
        assert!(ts::compile(&event).unwrap_err().message.contains("event's options are expires, not \"people\""));
        assert!(refused("  const d = approval(\"payout\")").starts_with("an approval is waited for"));
        // A route doesn't wait for one, and none resumes one.
        let in_route = "import { approval, flow, route } from \"holon\"\n\nflow(\"f\", { deployment: { port: 8080 } })\n\nroute.post(\"/a\", async (req) => {\n  const d = await approval(\"payout\")\n  return d.approved\n})\n";
        assert!(ts::compile(in_route).unwrap_err().message.starts_with("a route answers and is done"));
        let resumed = src("  const d = await approval(\"payout\")", "\nroute.get(\"/ok/:t\", () => \"ok\", { resumes: \"payout\" })\n");
        let d = compiled(&resumed).doc;
        let server = crate::flow::derive_server(&d.nodes, &d.edges, &mut MapResolver::new(), "8080", d.unit_settings());
        assert!(server.errors.iter().any(|e| e == "GET /ok/:t: \"payout\" is an approval, which people decide in Holon: no route resumes it"), "{:?}", server.errors);
        let token = src("  const d = await approval(\"payout\")
  const t = resume_token(\"payout\")", "").replace("approval, flow, route", "approval, flow, resume_token, route").replace("return d.approved", "return { ok: d.approved, t }");
        let d = compiled(&token).doc;
        let server = crate::flow::derive_server(&d.nodes, &d.edges, &mut MapResolver::new(), "8080", d.unit_settings());
        assert!(server.errors.iter().any(|e| e.contains("is an approval, which people decide in Holon: it has no token")), "{:?}", server.errors);
    }

    /// **Guards:** a name is one wait across a flow: a second `approval` named alike asking for
    /// other steps, in the same handler or another, or an `approval` and an `event` named alike,
    /// is refused where it is written, in one sentence naming both; the same approval twice (a
    /// helper two handlers call), or two names, compiles.
    /// **Why:** a run keeps one decision a name, so the second point was answered with the first's
    /// decision: a review showed a CFO step the run never asked (R22).
    #[test]
    fn a_wait_s_name_is_one_wait_across_the_flow() {
        let src = |pay: &str, refund: &str| {
            format!("import {{ action, approval, event, flow }} from \"holon\"\n\nflow(\"f\")\n\nexport const pay = action(async (order) => {{\n{pay}\n  return true\n}})\n\nexport const refund = action(async (order) => {{\n{refund}\n  return true\n}})\n")
        };
        let (one, cfo, paid, other) = (
            "  const a = await approval(\"payout\")",
            "  const b = await approval(\"payout\", { steps: [{ role: \"cfo\" }] })",
            "  const c = await event(\"payout\")",
            "  const d = await approval(\"refund\", { steps: [{ role: \"cfo\" }] })",
        );
        let both = "an approval asking for a person and an approval asking for a person holding cfo are both named \"payout\": a run keeps one decision a name, so the second would be answered with the first's, and what it asks for never asked. Name them apart";
        let event = "an approval asking for a person and an event are both named \"payout\": a run keeps one decision a name, so the second would be answered with the first's, and what it asks for never asked. Name them apart";
        // Its decision used, as a handler that compiles uses it.
        let used = |wait: &str, v: &str| format!("{wait}\n  if (!{v}.approved) {{\n    return false\n  }}");
        let (a, d) = (used(one, "a"), used(other, "d"));
        // (what, pay's body, refund's body, the refusal and the line it is on, or none).
        type Row<'a> = (&'a str, String, &'a str, Option<(&'a str, u32)>);
        let rows: [Row; 6] = [
            ("two approvals named alike in one handler", format!("{one}\n{cfo}"), "", Some((both, 7))),
            ("in two handlers", one.to_string(), cfo, Some((both, 11))),
            ("an approval and an event", one.to_string(), paid, Some((event, 11))),
            ("the same approval in two handlers", a.clone(), &a, None),
            ("two names", a.clone(), &d, None),
            ("one approval", a.clone(), "", None),
        ];
        for (what, pay, refund, refused) in rows {
            let got = ts::compile(&src(&pay, refund));
            match refused {
                Some((said, line)) => {
                    let e = got.err().unwrap_or_else(|| panic!("{what}: compiles"));
                    assert_eq!((e.message.as_str(), e.span.start.line), (said, line), "{what}");
                }
                None => assert!(got.is_ok(), "{what}: {:?}", got.err().map(|e| e.message)),
            }
        }
        // A unit built otherwise (a canvas) is refused by what it asks for, as a server reads it.
        let asks = |items: &[&str]| holon_core::approval::named_apart(items.iter().copied());
        assert_eq!(asks(&["Approval(\"payout/person\")", "Approval(\"payout/person:cfo\")"]).as_deref(), Some(both));
        assert_eq!(asks(&["Approval(\"payout/person\")", "Await(\"payout\")"]).as_deref(), Some(event));
        assert_eq!(asks(&["Approval(\"payout/person\")", "Approval(\"refund/person:cfo\")", "Await(\"went\")", "NetworkIngress"]), None);
    }

    /// **Guards:** an approval's options make the steps the canonical text says, each way of
    /// writing them (`people`, a flat `steps`, `order: "any"`, stages); and every way that isn't
    /// steps is refused, in one sentence saying what to write.
    /// **Why:** the canonical text is the permission a person approves: options read otherwise
    /// would ask people other than the ones written.
    #[test]
    fn an_approval_s_options_are_its_steps_or_say_why_not() {
        let src = |options: &str| {
            format!(
                "import {{ action, approval, flow, route }} from \"holon\"\n\nflow(\"f\", {{ deployment: {{ port: 8080 }} }})\n\nroute.post(\"/a\", (req) => pay(req.json))\n\nexport const pay = action(async (order) => {{\n  const d = await approval(\"payout\", {options})\n  return d.approved\n}})\n"
            )
        };
        let steps = |options: &str| {
            let doc = compiled(&src(options)).doc;
            doc.nodes.iter().find(|n| n.data.name == "approval").expect("an approval").param("steps").to_string()
        };
        for (options, canonical) in [
            ("{}", "person"),
            ("{ people: 3 }", "person*3"),
            ("{ steps: [{ people: 2 }] }", "person*2"),
            ("{ steps: [{ role: \"classifier\", kind: \"agent\" }, { role: \"reviewer\" }, { role: \"approver\" }] }", "agent:classifier>person:reviewer>person:approver"),
            ("{ steps: [{ role: \"reviewer\" }, { role: \"approver\" }], order: \"any\" }", "person:reviewer+person:approver"),
            ("{ steps: [{ role: \"reviewer\" }, { role: \"approver\" }], order: \"sequence\" }", "person:reviewer>person:approver"),
            ("{ steps: [[{ role: \"a\" }, { role: \"b\" }], { role: \"c\", people: 2 }] }", "person:a+person:b>person:c*2"),
            ("{ steps: [{ role: \"x-1\", kind: \"person\" }, {}], expires: \"1d\" }", "person:x-1>person"),
            ("{ steps: [{ role: \"drafter\", kind: \"agent\" }, { role: \"editor\", starter: true }] }", "agent:drafter>person:editor^"),
            ("{ steps: [{ starter: true, people: 2 }] }", "person*2^"),
        ] {
            assert_eq!(steps(options), canonical, "{options}");
        }
        let six = format!("{{ steps: [{}] }}", ["{ role: \"a\" }"; 6].join(", "));
        let long = format!("{{ steps: [{{ role: \"{}\" }}] }}", "r".repeat(65));
        for (options, said) in [
            ("{ people: 2, steps: [{ role: \"approver\" }] }", "people is the short form of one step: write people in the step, { role: \"approver\", people: 2 }"),
            ("{ order: \"any\" }", "order says how the steps are taken: steps: [{ role: \"a\" }, { role: \"b\" }], order: \"any\""),
            ("{ steps: [[{ role: \"a\" }, { role: \"b\" }]], order: \"any\" }", "order goes with a flat list of steps: a stage's steps are taken in any order, and the stages in turn"),
            ("{ steps: [{ role: \"a\" }], order: \"all\" }", "order is \"sequence\" (when left out), each step after the one before, or \"any\": order: \"any\""),
            ("{ steps: [] }", "an approval has at least one step: steps: [{ role: \"approver\" }]"),
            ("{ steps: { role: \"a\" } }", "steps is a list of steps: steps: [{ role: \"reviewer\" }, { role: \"approver\" }]"),
            ("{ steps: [\"approver\"] }", "a step is an object: { role: \"reviewer\" }, { role: \"classifier\", kind: \"agent\" }"),
            ("{ steps: [[{ role: \"a\" }]] }", "a stage of one step is that step: write { role: \"a\" }, not [{ role: \"a\" }]"),
            ("{ steps: [[], { role: \"a\" }] }", "a stage has two or more steps, taken in any order: [{ role: \"a\" }, { role: \"b\" }]"),
            ("{ steps: [[{ role: \"a\" }, [{ role: \"b\" }, { role: \"c\" }]]] }", "a stage is a list of steps, not of stages: steps: [[{ role: \"a\" }, { role: \"b\" }], { role: \"c\" }]"),
            ("{ steps: [{ kind: \"agent\" }] }", "an agent's step names the role it decides by: { role: \"classifier\", kind: \"agent\" }"),
            ("{ steps: [{ role: \"ci\", kind: \"service\" }] }", "a step's kind is \"person\" (when left out) or \"agent\": a service never decides an approval"),
            ("{ steps: [{ role: \"a\", people: 6 }] }", "a step's people is how many different principals take it, a number from 1 to 5: { role: \"approver\", people: 2 }"),
            ("{ steps: [{ role: \"a b\" }] }", "\"a b\" isn't a role's name: letters, digits, - and _, at most 64"),
            ("{ steps: [{ role: approver }] }", "a step's role is a name in quotes: { role: \"reviewer\" }"),
            ("{ steps: [{ role: \"a\", who: \"ada\" }] }", "a step's fields are role, kind, people and starter, not \"who\""),
            ("{ steps: [{ role: \"a\", starter: false }] }", "starter: true lets whoever started the run, or one acting for them, take the step; left out, they may not: { role: \"editor\", starter: true }"),
            ("{ steps: [{ role: \"a\", starter: \"yes\" }] }", "starter: true lets whoever started the run, or one acting for them, take the step; left out, they may not: { role: \"editor\", starter: true }"),
            (six.as_str(), "an approval has at most 5 steps, not 6"),
            (long.as_str(), &format!("\"{}\" isn't a role's name: letters, digits, - and _, at most 64", "r".repeat(65))),
        ] {
            assert_eq!(ts::compile(&src(options)).map(|_| ()).unwrap_err().message, said, "{options}");
        }
    }

    /// A route answers and is done: what waits is an action it starts, `pay(x)` without `await`,
    /// which answers once the run finishes or first waits (docs/L4s/typescript-syntax-L4.md §9).
    /// A route that waits, or hands out a token of its own, is refused, saying what to write
    /// instead.
    #[test]
    fn a_route_starts_what_waits() {
        let refused = |body: &str| {
            let src = r#"import { event, flow, resume_token, route } from "holon"

flow("f", { deployment: { port: 8080 } })

route.post("/a", async (req) => {
BODY
})

route.get("/paid/:t", () => "ok", { resumes: "paid" })
"#;
            ts::compile(&src.replace("BODY", body)).unwrap_err().message
        };
        for body in ["  const paid = await event(\"paid\", { expires: \"1h\" })\n  return paid.method", "  return `/paid/${resume_token(\"paid\")}`"] {
            assert!(refused(body).starts_with("a route answers and is done, so it doesn't wait"), "{body}");
        }
        // In an action it waits, and a route starts it: this flow's own, or another flow's.
        let own = compiled(
            r#"import { action, event, flow, route } from "holon"

flow("f", { deployment: { port: 8080 } })

route.post("/a", (req) => {
  const started = pay(req.json)
  return started.waiting.paid
})

export const pay = action(async (order) => {
  const paid = await event("paid", { expires: "1h" })
  return paid.method
})
"#,
        )
        .doc;
        let start = own.nodes.iter().find(|n| n.data.name == "flow_start").expect("a start");
        assert_eq!((start.param("flow"), start.param("action")), ("f", "pay"));
        let other = compiled(
            r#"import { flow, route, status } from "holon"
import { charge } from "flow:billing"

flow("f", { deployment: { port: 8080 } })

route.post("/a", (req) => {
  charge()
  return status(204)
})
"#,
        )
        .doc;
        let start = other.nodes.iter().find(|n| n.data.name == "flow_start").expect("a start");
        assert_eq!((start.param("flow"), start.param("action")), ("billing", "charge"));
        // What isn't an action, or a start given more than its one value, is refused.
        let error = |src: &str| ts::compile(src).unwrap_err().message;
        assert!(error("import { flow, route } from \"holon\"\n\nflow(\"f\", { deployment: { port: 8080 } })\n\nroute.post(\"/a\", (req) => nope(1))\n").starts_with("unknown function \"nope\""));
        assert!(
            error("import { action, flow, route } from \"holon\"\n\nflow(\"f\", { deployment: { port: 8080 } })\n\nroute.post(\"/a\", (req) => pay(1, { now: true }))\n\nexport const pay = action((x) => x)\n")
                .starts_with("an action is sent one value")
        );
    }

    /// `every("2s", () => { … })` is a clock handler: its tick node, everything wired to it, its
    /// sinks tied to the tick, and `now` in it the tick's time (docs/L4s/triggers-L4.md §2, §3).
    #[test]
    fn every_blocks_are_clock_handlers_tied_to_their_tick() {
        let d = compiled(
            r#"import { every, flow, route } from "holon"
import state from "state"
import ticks from "channel:ticks"
import { now } from "holon:clock"

flow("f", { deployment: { port: 8080 } })

every("2s", () => {
  state.n = (state.n ?? 0) + 1
  ticks.send(now)
})

route.get("/n", () => state.n ?? 0)
"#,
        )
        .doc;
        let every = d.nodes.iter().find(|n| n.is_template("every")).expect("the tick");
        assert_eq!(every.param("seconds"), "2");
        assert!(!d.nodes.iter().any(|n| n.data.name == "clock"), "now in a block is the tick's");
        let from = |leaf: &str, input: &str| {
            let n = d.nodes.iter().find(|n| n.data.name == leaf).unwrap();
            d.edges.iter().find(|w| w.target == n.id && w.input() == input).map(|w| (w.source.clone(), w.output().to_string()))
        };
        let tick = Some((every.id.clone(), "now".to_string()));
        // The count's `+` can fail (stage 3 step 6): it is made at the tick, and the write and
        // the line below it past it, on a link that holds the tick.
        assert_eq!(from("add", TRIGGER), tick, "the count is made at the tick");
        let link = from("store_write", TRIGGER).expect("the write is tied");
        assert_eq!(from("channel_send", TRIGGER), Some(link.clone()), "the send past the count too");
        let guard = d.nodes.iter().find(|n| n.id == link.0).expect("the link");
        assert!(guard.data.name == "guard" && d.edges.iter().any(|w| w.target == guard.id && w.input() == "value" && Some((w.source.clone(), w.output().to_string())) == tick), "a link that holds the tick");
        assert_eq!(from("channel_send", "pack"), tick, "now");

        let mut store = MapResolver::new();
        let server = crate::flow::derive_server(&d.nodes, &d.edges, &mut store, "8080", d.unit_settings());
        assert_eq!(server.errors, Vec::<String>::new());
        assert_eq!((server.endpoints.len(), server.clocks.iter().map(|c| c.label.as_str()).collect::<Vec<_>>()), (1, vec!["every 2s"]));
        // A flow of clocks alone is a server with no port.
        let d = compiled("import { every, flow } from \"holon\"\nimport state from \"state\"\n\nflow(\"f\")\n\nevery(\"1h\", () => {\n  state.n = (state.n ?? 0) + 1\n})\n").doc;
        let server = crate::flow::derive_server(&d.nodes, &d.edges, &mut store, "", d.unit_settings());
        let unit = server.server_hash.as_deref().and_then(holon_core::parse_hash).and_then(|h| store.resolve(&h)).expect("a server");
        let read = holon_core::read_server(unit, &store).unwrap();
        assert_eq!((default_port(&read), read.routes.len(), read.clocks[0].seconds), (None, 0, 3600));

        // A clock answers nobody: the reader says so at its return.
        assert_eq!(error("import { every, flow } from \"holon\"\n\nflow(\"f\")\n\nevery(\"2s\", () => {\n  return 1\n})\n"), (6, 10, "a clock's run answers nobody: return alone ends it".into()));
        assert_eq!(
            error("import { every, flow } from \"holon\"\n\nflow(\"f\")\n\nevery(\"2s\", (now) => {\n  const n = now\n})\n"),
            (5, 1, "the handler does nothing: write something in it (state, a collection, a channel)".into())
        );
        assert_eq!(
            error("import { every, flow } from \"holon\"\nimport state from \"state\"\n\nflow(\"f\")\n\nevery(\"1.5s\", () => {\n  state.n = 1\n})\n").2,
            "every 1.5s: a clock runs every whole number of seconds, from 1s to 366d"
        );
        assert_eq!(
            error("import { every, flow } from \"holon\"\nimport state from \"state\"\n\nflow(\"f\")\n\nevery(\"2s\", (now) => {\n  state.a = now\n})\n\nevery(\"2s\", (now) => {\n  state.b = now\n})\n"),
            (10, 1, "2s is written twice: one handler per period".into())
        );
        // A write that reads nothing of the tick is still the block's: tied to it.
        let d = compiled("import { every, flow } from \"holon\"\nimport state from \"state\"\n\nflow(\"f\")\n\nevery(\"2s\", () => {\n  state.n = 1\n})\n").doc;
        assert!(d.edges.iter().any(|w| w.source.starts_with("every") && w.input() == TRIGGER));
    }

    /// `export const reset = action((input) => { … })` is an action: its `action` node, everything
    /// wired to it, its sinks tied to what was sent, what it returns its answer
    /// (docs/L4s/triggers-L4.md §2, §3).
    #[test]
    fn action_blocks_are_actions_tied_to_what_was_sent() {
        let src = r#"import { action, flow, route } from "holon"
import state from "state"

flow("f", { deployment: { port: 8080 } })

export const reset = action((input) => {
  state.ticks = input.to ?? 0
  return { was: state.ticks ?? 0 }
})

export const note = action((n) => {
  state.note = n
})

route.get("/n", () => state.ticks ?? 0)
"#;
        let d = compiled(src).doc;
        let actions: Vec<&crate::canvas::Node> = d.nodes.iter().filter(|n| n.is_template("action")).collect();
        assert_eq!(actions.iter().map(|n| n.param("name")).collect::<Vec<_>>(), ["reset", "note"]);
        let into = |id: &str, input: &str| d.edges.iter().find(|w| w.target == id && w.input() == input).map(|w| (w.source.clone(), w.output().to_string()));
        let sent = Some((actions[0].id.clone(), "input".to_string()));
        let writes: Vec<&crate::canvas::Node> = d.nodes.iter().filter(|n| n.data.name == "store_write").collect();
        // `input.to` fails where nothing was sent (stage 3 step 4: an action's input may be
        // missing, `pay(req.json)`): the write is tied to what was sent, held past that read.
        let (hold, _) = into(&writes[0].id, TRIGGER).expect("the write is tied");
        let read = d.nodes.iter().find(|n| n.data.name == "field" && n.param("name") == "to").expect("input.to");
        let failed = into(&hold, "cond").and_then(|(not, _)| into(&not, "v")).and_then(|(has, _)| into(&has, "value"));
        assert_eq!(failed, Some((read.id.clone(), holon_core::FAILED.to_string())), "held past the read's failure");
        assert_eq!(into(&hold, "value"), sent, "the write is tied to what was sent");
        let respond = d.nodes.iter().find(|n| n.is_template("respond") && into(&n.id, "request") == sent).expect("the action's respond");
        assert_eq!((respond.param("status"), respond.param("missing")), ("200", "404"));

        let mut store = MapResolver::new();
        let server = crate::flow::derive_server(&d.nodes, &d.edges, &mut store, "8080", d.unit_settings());
        assert_eq!(server.errors, Vec::<String>::new());
        assert_eq!(server.actions.iter().map(|a| a.label.as_str()).collect::<Vec<_>>(), ["action reset", "action note"]);
        let unit = server.server_hash.as_deref().and_then(holon_core::parse_hash).and_then(|h| store.resolve(&h)).expect("a server");
        let read = holon_core::read_server(unit, &store).unwrap();
        assert_eq!((default_port(&read), read.routes.len(), read.actions.len()), (Some(8080), 1, 2));
        // A flow of actions alone listens on no port.
        let d = compiled("import { action, flow } from \"holon\"\nimport state from \"state\"\n\nflow(\"f\")\n\nexport const reset = action(() => {\n  state.n = 0\n})\n").doc;
        let server = crate::flow::derive_server(&d.nodes, &d.edges, &mut store, "", d.unit_settings());
        let unit = server.server_hash.as_deref().and_then(holon_core::parse_hash).and_then(|h| store.resolve(&h)).expect("a server");
        assert_eq!(holon_core::read_server(unit, &store).unwrap().port, None);

        // An action answers with a value alone: the reader refuses a status.
        assert_eq!(
            error("import { action, flow, status } from \"holon\"\n\nflow(\"f\")\n\nexport const a = action(() => {\n  return status(201, 1)\n})\n").2,
            "an action answers with a value alone: return it, without status or respond"
        );
        assert_eq!(
            error("import { action, flow } from \"holon\"\n\nflow(\"f\")\n\nexport const a = action((input) => {\n  const n = input\n})\n").2,
            "the action does nothing: return something, or write something (state, a collection, a channel)"
        );
        assert_eq!(
            error("import { action, flow } from \"holon\"\nimport state from \"state\"\n\nflow(\"f\")\n\nexport const a = action((x) => {\n  state.a = x\n})\n\nexport const a = action((y) => {\n  state.b = y\n})\n").2,
            "the action a is written twice: one handler per name"
        );
        // Answering twice: the reader refuses what follows the first return.
        assert_eq!(
            error("import { action, flow } from \"holon\"\n\nflow(\"f\")\n\nexport const a = action(() => {\n  return 1\n  return 2\n})\n"),
            (7, 3, "nothing after a return runs: remove it".into())
        );
        // An answer that reads nothing of what was sent is still the action's.
        compiled("import { action, flow } from \"holon\"\n\nflow(\"f\")\n\nexport const ping = action(() => \"pong\")\n");
    }

    /// `on.file.created(drop, (f) => { … })` is a file handler: its `on_file` node, everything
    /// wired to it, its sinks tied to the file, and `f` the file's handle (docs/L4s/triggers-L4.md
    /// §2, §3).
    #[test]
    fn on_mail_blocks_are_mail_handlers_tied_to_their_message() {
        let src = r#"import { flow, on, route } from "holon"
import state from "state"
import remit from "mail:remit"

flow("f", { deployment: { port: 8080 } })

on.mail(remit, (m) => {
  state.last = m.subject
}, { log: "lazy" })

route.get("/last", () => state.last)
"#;
        let d = compiled(src).doc;
        let on: Vec<&crate::canvas::Node> = d.nodes.iter().filter(|n| n.is_template("on_mail")).collect();
        assert_eq!(on.iter().map(|n| (n.param("mail"), n.param("log"))).collect::<Vec<_>>(), [("remit", "lazy")]);
        assert!(!d.nodes.iter().any(|n| n.data.name == "mail_arrival"), "m in a block is its on_mail node's");
        let write = d.nodes.iter().find(|n| n.data.name == "store_write").unwrap();
        let tied = d.edges.iter().find(|w| w.target == write.id && w.input() == TRIGGER).map(|w| (w.source.clone(), w.output().to_string()));
        assert_eq!(tied, Some((on[0].id.clone(), "message".to_string())), "the write is tied to the message");

        let mut store = MapResolver::new();
        let server = crate::flow::derive_server(&d.nodes, &d.edges, &mut store, "8080", d.unit_settings());
        assert_eq!(server.errors, Vec::<String>::new());
        assert_eq!(server.mails.iter().map(|m| (m.mail.as_str(), m.label.as_str())).collect::<Vec<_>>(), [("remit", "on mail remit")]);
        let unit = server.server_hash.as_deref().and_then(holon_core::parse_hash).and_then(|h| store.resolve(&h)).expect("a server");
        let read = holon_core::read_server(unit, &store).unwrap();
        assert_eq!((default_port(&read), read.mails.len(), read.mails[0].log), (Some(8080), 1, holon_core::LogLevel::Lazy));
        assert!(holon_core::capabilities(unit, &store).contains(holon_core::Capability::MailArrival("remit".into())));

        // A mail is an imported one; one handler a mail; a message's run answers nobody.
        let head = "import { flow, on } from \"holon\"\nimport state from \"state\"\nimport remit from \"mail:remit\"\nimport inbox from \"folder:inbox\"\n\nflow(\"f\")\n\n";
        for (body, said) in [
            ("on.mail(inbox, (m) => {\n  state.a = m.text\n})\n", "\"inbox\" isn't an imported mail: import inbox from \"mail:inbox\""),
            ("on.mail((m) => {\n  state.a = m.text\n})\n", "a mail handler takes its mail first"),
            ("on.mail(remit, (m) => {\n  state.a = m.text\n})\non.mail(remit, (n) => {\n  state.b = n.text\n})\n", "on mail remit is written twice: one handler per mail"),
            ("on.mail(remit, (m) => {\n  return 1\n})\n", "a mail handler's run answers nobody: return alone ends it"),
            ("on.mail(remit, (m) => {\n  state.a = m.text\n}, { matching: \"*\" })\n", "matching"),
        ] {
            let (_, _, e) = error(&format!("{head}{body}"));
            assert!(e.contains(said), "{said}: {e}");
        }
    }

    /// `on.feed(prices, (e) => { … })` is a feed handler: its `on_feed` node, its sinks tied to the
    /// event, `e` the event (host-capabilities L4 §5.9.2).
    #[test]
    fn on_feed_blocks_are_feed_handlers_tied_to_their_event() {
        let src = r#"import { flow, on, route } from "holon"
import state from "state"
import prices from "feed:prices"

flow("f", { deployment: { port: 8080 } })

on.feed(prices, (e) => {
  state.last = e.data.price
}, { log: "lazy" })

route.get("/last", () => state.last)
"#;
        let d = compiled(src).doc;
        let on: Vec<&crate::canvas::Node> = d.nodes.iter().filter(|n| n.is_template("on_feed")).collect();
        assert_eq!(on.iter().map(|n| (n.param("feed"), n.param("log"))).collect::<Vec<_>>(), [("prices", "lazy")]);
        assert!(!d.nodes.iter().any(|n| n.data.name == "feed_event"), "e in a block is its on_feed node's");
        // `e.data.price` fails where the event has no data (stage 3 step 4; `e.data` is a read of
        // the event, always there, which can't): the write is tied to the event, held past it.
        let write = d.nodes.iter().find(|n| n.data.name == "store_write").unwrap();
        let into = |id: &str, input: &str| d.edges.iter().find(|w| w.target == id && w.input() == input).map(|w| (w.source.clone(), w.output().to_string()));
        let (hold, _) = into(&write.id, TRIGGER).expect("the write is tied");
        let price = d.nodes.iter().find(|n| n.data.name == "field" && n.param("name") == "price").unwrap();
        let failed = into(&hold, "cond").and_then(|(not, _)| into(&not, "v")).and_then(|(has, _)| into(&has, "value"));
        assert_eq!(failed, Some((price.id.clone(), holon_core::FAILED.to_string())), "held past the read's failure");
        assert_eq!(into(&hold, "value"), Some((on[0].id.clone(), "event".to_string())), "the write is tied to the event");
        let data = d.nodes.iter().find(|n| n.data.name == "field" && n.param("name") == "data").unwrap();
        assert_eq!(data.param("missing"), "nothing", "a read of the event, which is always there, can't fail");

        let mut store = MapResolver::new();
        let server = crate::flow::derive_server(&d.nodes, &d.edges, &mut store, "8080", d.unit_settings());
        assert_eq!(server.errors, Vec::<String>::new());
        assert_eq!(server.feeds.iter().map(|f| (f.feed.as_str(), f.label.as_str())).collect::<Vec<_>>(), [("prices", "on feed prices")]);
        let unit = server.server_hash.as_deref().and_then(holon_core::parse_hash).and_then(|h| store.resolve(&h)).expect("a server");
        let read = holon_core::read_server(unit, &store).unwrap();
        assert_eq!((default_port(&read), read.feeds.len(), read.feeds[0].log), (Some(8080), 1, holon_core::LogLevel::Lazy));
        assert!(holon_core::capabilities(unit, &store).contains(holon_core::Capability::FeedEvent("prices".into())));

        // A feed is an imported one, listened to and nothing else; one handler a feed; an event's
        // run answers nobody.
        let head = "import { flow, on } from \"holon\"\nimport state from \"state\"\nimport prices from \"feed:prices\"\nimport remit from \"mail:remit\"\n\nflow(\"f\")\n\n";
        for (body, said) in [
            ("on.feed(remit, (e) => {\n  state.a = e.data\n})\n", "\"remit\" isn't an imported feed: import remit from \"feed:remit\""),
            ("on.feed((e) => {\n  state.a = e.data\n})\n", "a feed handler takes its feed first"),
            ("on.feed(prices, (e) => {\n  state.a = e.data\n})\non.feed(prices, (f) => {\n  state.b = f.data\n})\n", "on feed prices is written twice: one handler per feed"),
            ("on.feed(prices, (e) => {\n  return 1\n})\n", "a feed handler's run answers nobody: return alone ends it"),
            ("on.feed(prices, (e) => {\n  state.a = prices\n})\n", "\"prices\" is a feed: listen to it with on.feed(prices, (e) => { … })"),
            ("on.feed(prices, (e) => {\n  state.a = prices.read()\n})\n", "a feed has no \"read\""),
        ] {
            let (_, _, e) = error(&format!("{head}{body}"));
            assert!(e.contains(said), "{said}: {e}");
        }
    }

    /// A handler whose only write waits for a value, in an `if (x !== undefined)`, does something:
    /// the write is tied to that value, not to the handler's trigger. Without the write it does
    /// nothing, as before.
    #[test]
    fn a_handler_whose_only_write_waits_for_a_value_does_something() {
        let head = "import { action, every, flow, on } from \"holon\"\nimport state from \"state\"\nimport kept from \"collection:kept\"\nimport drop from \"folder:drop\"\nimport remit from \"mail:remit\"\nimport posts from \"feed:posts\"\n\nflow(\"f\", { deployment: { port: 8080 } })\n\n";
        for (open, k, write, nothing) in [
            ("every(\"2s\", (now) => {\n", "  const k = state.on ? now : undefined\n", "  if (k !== undefined) state.last = k\n", "the handler does nothing"),
            ("on.file.created(drop, (f) => {\n", "  const k = f.size > 0 ? f.name : undefined\n", "  if (k !== undefined) state.last = k\n", "the handler does nothing"),
            ("on.mail(remit, (m) => {\n", "  const k = m.subject !== \"\" ? m.subject : undefined\n", "  if (k !== undefined) state.last = k\n", "the handler does nothing"),
            ("on.feed(posts, (e) => {\n", "  const k = e.data.x ? e.data : undefined\n", "  if (k !== undefined) kept[\"a\"] = k\n", "the handler does nothing"),
            ("export const keep = action((input) => {\n", "  const k = input.x ? input : undefined\n", "  if (k !== undefined) state.last = k\n", "the action does nothing"),
        ] {
            let src = format!("{head}{open}{k}{write}}})\n");
            let d = compiled(&src).doc;
            // A read of a part and a comparison take a trigger too (stage 3 steps 4 and 5), to be
            // made where they are reached.
            let sink = d.nodes.iter().find(|n| n.data.inputs.iter().any(|p| p.name == TRIGGER) && !holon_core::pure_and_reached(&n.data.name)).expect("the write");
            let tied = d.edges.iter().find(|w| w.target == sink.id && w.input() == TRIGGER).and_then(|w| d.nodes.iter().find(|n| n.id == w.source));
            assert_eq!(tied.map(|n| n.data.name.as_str()), Some("guard"), "{open}: tied to k, the choice");
            let mut store = MapResolver::new();
            let server = crate::flow::derive_server(&d.nodes, &d.edges, &mut store, "8080", d.unit_settings());
            assert_eq!(server.errors, Vec::<String>::new(), "{src}");

            let (line, _, e) = error(&format!("{head}{open}{k}}})\n"));
            assert_eq!((line, e.split(':').next()), (10, Some(nothing)), "{open}");
        }

        // So does one whose only write is a function's, waiting for a value in it.
        let src = format!("{head}function keep(x) {{\n  const k = x.x ? x : undefined\n  if (k !== undefined) state.last = k\n  return x.n + 1\n}}\n\non.feed(posts, (e) => {{\n  keep(e.data)\n}})\n");
        let d = compiled(&src).doc;
        let mut store = MapResolver::new();
        text::restore(&d, &mut store, &Names::new());
        assert_eq!(crate::flow::derive_server(&d.nodes, &d.edges, &mut store, "8080", d.unit_settings()).errors, Vec::<String>::new(), "{src}");
    }

    /// `on.queue(payouts, (m) => { … })` is a queue handler: its `on_queue` node, its sinks tied to
    /// the message, `m` the message; `retries.send({ data, group })` sends one (host-capabilities
    /// L4 §5.9.9).
    #[test]
    fn on_queue_blocks_are_queue_handlers_and_a_queue_is_sent_to() {
        let src = r#"import { flow, on, route } from "holon"
import state from "state"
import payouts from "queue:payouts"
import retries from "queue:retries"

flow("f", { deployment: { port: 8080 } })

on.queue(payouts, (m) => {
  state.last = m.data
  retries.send({ data: m.data, group: "acct_1" })
}, { log: "lazy" })

route.get("/last", () => state.last)
"#;
        let d = compiled(src).doc;
        let on: Vec<&crate::canvas::Node> = d.nodes.iter().filter(|n| n.is_template("on_queue")).collect();
        assert_eq!(on.iter().map(|n| (n.param("queue"), n.param("log"))).collect::<Vec<_>>(), [("payouts", "lazy")]);
        assert!(!d.nodes.iter().any(|n| n.data.name == "queue_message"), "m in a block is its on_queue node's");
        let write = d.nodes.iter().find(|n| n.data.name == "store_write").unwrap();
        let tied = d.edges.iter().find(|w| w.target == write.id && w.input() == TRIGGER).map(|w| (w.source.clone(), w.output().to_string()));
        assert_eq!(tied, Some((on[0].id.clone(), "message".to_string())), "the write is tied to the message");
        let send = d.nodes.iter().find(|n| n.data.name == "queue_send").unwrap();
        assert_eq!(send.param("queue"), "retries");

        let mut store = MapResolver::new();
        let server = crate::flow::derive_server(&d.nodes, &d.edges, &mut store, "8080", d.unit_settings());
        assert_eq!(server.errors, Vec::<String>::new());
        assert_eq!(server.queues.iter().map(|q| (q.queue.as_str(), q.label.as_str())).collect::<Vec<_>>(), [("payouts", "on queue payouts")]);
        let unit = server.server_hash.as_deref().and_then(holon_core::parse_hash).and_then(|h| store.resolve(&h)).expect("a server");
        let read = holon_core::read_server(unit, &store).unwrap();
        assert_eq!((default_port(&read), read.queues.len(), read.queues[0].log), (Some(8080), 1, holon_core::LogLevel::Lazy));
        let caps = holon_core::capabilities(unit, &store);
        assert!(caps.contains(holon_core::Capability::QueueMessage("payouts".into())));
        assert!(caps.contains(holon_core::Capability::QueueSend("retries".into())));

        // A queue is an imported one; one handler a queue; a message's run answers nobody; a queue
        // is listened to or sent one message.
        let head = "import { flow, on } from \"holon\"\nimport state from \"state\"\nimport payouts from \"queue:payouts\"\nimport remit from \"mail:remit\"\n\nflow(\"f\")\n\n";
        for (body, said) in [
            ("on.queue(remit, (m) => {\n  state.a = m.data\n})\n", "\"remit\" isn't an imported queue: import remit from \"queue:remit\""),
            ("on.queue((m) => {\n  state.a = m.data\n})\n", "a queue handler takes its queue first"),
            ("on.queue(payouts, (m) => {\n  state.a = m.data\n})\non.queue(payouts, (n) => {\n  state.b = n.data\n})\n", "on queue payouts is written twice: one handler per queue"),
            ("on.queue(payouts, (m) => {\n  return 1\n})\n", "a queue handler's run answers nobody: return alone ends it"),
            ("on.queue(payouts, (m) => {\n  state.a = payouts\n})\n", "\"payouts\" is a queue: send to it with payouts.send({ data })"),
            ("on.queue(payouts, (m) => {\n  state.a = payouts.read()\n})\n", "a queue has no \"read\""),
            ("on.queue(payouts, (m) => {\n  payouts.send(m.data, \"g\")\n})\n", "payouts.send takes one message"),
            ("on.queue(payouts, (m) => {\n  payouts.send({ body: m.data })\n})\n", "a queue's message has no \"body\": data, and group for a FIFO queue"),
            ("on.queue(payouts, (m) => {\n  payouts.send({ group: \"g\" })\n})\n", "a queue's message needs its data"),
        ] {
            let (_, _, e) = error(&format!("{head}{body}"));
            assert!(e.contains(said), "{said}: {e}");
        }
    }

    /// `route.websocket(path, { open, message, close })` is a `websocket` node for each block, its
    /// sinks tied to its record: `open` answers as a route does, `message` with a value alone,
    /// `close` nobody; a block may be a method, and its level its own (host-capabilities L4
    /// §5.12.14).
    #[test]
    fn websocket_blocks_are_handlers_each_answering_its_way() {
        let src = r#"import { flow, route } from "holon"
import people from "collection:people"
import room from "channel:room"
import { now } from "holon:clock"

flow("f", { deployment: { port: 8080 } })

route.websocket("/room/:name", {
  open: (req) => {
    people[req.conn] = { name: req.params.name, since: now }
    return room.subscribe()
  },
  message(m) {
    room.send({ from: people[m.conn].name, text: m.text })
    return { sent: m.json.n ?? 0 }
  },
  close: ({ conn }) => {
    delete people[conn]
  },
}, { log: { message: "lazy" } })
"#;
        let d = compiled(src).doc;
        let blocks: Vec<&crate::canvas::Node> = d.nodes.iter().filter(|n| n.is_template("websocket")).collect();
        assert_eq!(
            blocks.iter().map(|n| (n.param("path"), n.param("on"), n.param("log"))).collect::<Vec<_>>(),
            [("/room/:name", "open", ""), ("/room/:name", "message", "lazy"), ("/room/:name", "close", "")]
        );
        let tied = |leaf: &str| {
            let n = d.nodes.iter().find(|n| n.data.name == leaf).unwrap();
            d.edges.iter().find(|w| w.target == n.id && w.input() == TRIGGER).map(|w| (w.source.clone(), w.output().to_string()))
        };
        assert_eq!(tied("collection_put"), Some((blocks[0].id.clone(), "request".into())), "open's write is tied to its record");
        // The send's content reads a collection, which can fail (S2 4), and a field of what it
        // gave, which fails where it gave nothing (stage 3 step 4: `people[m.conn].name` throws
        // for one not there): the send is tied to its record held past both
        // (`guard(!has_value(failed), …)`), as a line's doing is tied past the steps to its left
        // that can fail.
        let (mut held, _) = tied("channel_send").expect("the send is tied");
        let mut past = Vec::new();
        let into = |at: &str, input: &str| d.edges.iter().find(|w| w.target == at && w.input() == input).map(|w| (w.source.clone(), w.output().to_string()));
        while d.nodes.iter().any(|n| n.id == held && n.data.name == "guard") {
            let (not, _) = into(&held, "cond").expect("a hold's test");
            let (has, _) = into(&not, "v").expect("not what failed");
            past.push(into(&has, "value").expect("what failed"));
            held = into(&held, "value").expect("what is held").0;
        }
        assert_eq!(held, blocks[1].id, "message's send is tied to its record");
        let read = d.nodes.iter().find(|n| n.data.name == "collection_get").unwrap();
        let name = d.nodes.iter().find(|n| n.data.name == "field" && n.param("name") == "name" && d.edges.iter().any(|w| w.source == read.id && w.target == n.id)).unwrap();
        assert_eq!(past.iter().map(|(id, _)| id.clone()).collect::<std::collections::BTreeSet<_>>(), std::collections::BTreeSet::from([read.id.clone(), name.id.clone()]), "held past the read's failure and the field's");
        assert_eq!(tied("collection_delete"), Some((blocks[2].id.clone(), "request".into())), "close's delete is tied to its record");

        let mut store = MapResolver::new();
        let server = crate::flow::derive_server(&d.nodes, &d.edges, &mut store, "8080", d.unit_settings());
        assert_eq!(server.errors, Vec::<String>::new());
        assert_eq!(
            server.websockets.iter().map(|w| w.label.as_str()).collect::<Vec<_>>(),
            ["WebSocket /room/:name open", "WebSocket /room/:name message", "WebSocket /room/:name close"]
        );
        let unit = server.server_hash.as_deref().and_then(holon_core::parse_hash).and_then(|h| store.resolve(&h)).expect("a server");
        let read = holon_core::read_server(unit, &store).unwrap();
        assert_eq!((default_port(&read), read.websockets.len()), (Some(8080), 1));
        let levels: Vec<holon_core::LogLevel> = read.websockets[0].blocks().map(|b| b.log).collect();
        assert_eq!(levels, [holon_core::LogLevel::Strict, holon_core::LogLevel::Lazy, holon_core::LogLevel::Strict]);
        let caps = holon_core::capabilities(unit, &store);
        assert!(caps.contains(holon_core::Capability::WebSocket("/room/:name".into())));
        assert!(caps.contains(holon_core::Capability::ChannelRead("room".into())));
        assert!(caps.contains(holon_core::Capability::ChannelSend("room".into())));

        // A websocket's path is a page's or a connection's.
        let page = format!("{src}\nroute.get(\"/room/:who\", () => \"a page\")\n");
        let d = compiled(&page).doc;
        let errors = crate::flow::derive_server(&d.nodes, &d.edges, &mut MapResolver::new(), "8080", d.unit_settings()).errors;
        assert!(errors.iter().any(|e| e.contains("WebSocket /room/:name clashes with GET /room/:who")), "{errors:?}");

        // One block of each at least, each a function; one call a path; open answers as a route,
        // message with a value alone, close nobody; none waits; the levels name its blocks.
        let head = "import { event, flow, route, status } from \"holon\"\nimport state from \"state\"\n\nflow(\"f\", { deployment: { port: 8080 } })\n\n";
        for (body, said) in [
            ("route.websocket(\"/w\", {})\n", "a websocket has one block at least: open, message or close"),
            ("route.websocket(\"/w\", { ping: (m) => m.text })\n", "a websocket's blocks are open, message and close, not \"ping\""),
            ("route.websocket(\"/w\", { message: (m) => m.text, message: (n) => n.text })\n", "key \"message\" is written twice on line 6: keep the one you mean"),
            ("route.websocket(\"/w\", { message: state.handler })\n", "a websocket's message is a function: message: (m) => …"),
            ("route.websocket(\"/w\", (m) => m.text)\n", "a websocket's blocks are an object"),
            ("route.websocket(\"/w\", { message: (m) => m.text })\nroute.websocket(\"/w\", { close: (c) => { state.c = c.code } })\n", "WebSocket /w is written twice: its blocks go in one route.websocket"),
            ("route.websocket(\"/w\", { message: (m) => status(400) })\n", "a message block answers on its connection with a value alone"),
            ("route.websocket(\"/w\", { close: (c) => c.code })\n", "a close block's run answers nobody"),
            ("route.websocket(\"/w\", { close: (c) => {\n  const code = c.code\n} })\n", "the close block does nothing"),
            ("route.websocket(\"/w\", { open: (req) => {\n  return\n} })\n", "an open block answers as a route does: return status(204) to accept the connection"),
            ("route.websocket(\"/w\", { message: async (m) => {\n  const paid = await event(\"paid\")\n  return paid.method\n} })\n", SOCKET_WAITS),
            ("route.websocket(\"/w\", { message: (m) => m.text }, { log: { close: \"lazy\" } })\n", "log names close, which this websocket doesn't have"),
            ("route.websocket(\"/w\", { message: (m) => m.text }, { log: \"loud\" })\n", "log is \"strict\", \"lazy\" or \"unrecorded\""),
            ("route.websocket(\"/w\", { message: (m) => m.text }, { log: { ping: \"lazy\" } })\n", "log is given by block, open, message or close, not \"ping\""),
            ("route.websocket(\"/w\", { message: (m) => m.text }, { resumes: \"paid\" })\n", "a websocket's option is log, not \"resumes\""),
            ("route.chat(\"/w\", (req) => 1)\n", "route has no \"chat\": get, post, put, patch, delete or websocket"),
        ] {
            let (_, _, e) = error(&format!("{head}{body}"));
            assert!(e.contains(said), "{said}: {e}");
        }
    }

    #[test]
    fn on_file_blocks_are_file_handlers_tied_to_their_file() {
        let src = r#"import { flow, on, route } from "holon"
import state from "state"
import done from "folder:done"
import drops from "channel:drops"
import drop from "folder:drop"

flow("f", { deployment: { port: 8080 } })

on.file.created(drop, (f) => {
  drops.send(f.name)
  done[f.name] = f
})

on.file.deleted(drop, (gone) => {
  state.last = gone.name
}, { matching: "*.csv" })

route.get("/n", () => state.last)
"#;
        let d = compiled(src).doc;
        let on: Vec<&crate::canvas::Node> = d.nodes.iter().filter(|n| n.is_template("on_file")).collect();
        assert_eq!(on.iter().map(|n| (n.param("folder"), n.param("on"), n.param("matching"))).collect::<Vec<_>>(), [("drop", "new", ""), ("drop", "deleted", "*.csv")]);
        assert!(!d.nodes.iter().any(|n| n.data.name == "file_arrival"), "f in a block is its on_file node's");
        let from = |leaf: &str, input: &str| {
            let n = d.nodes.iter().find(|n| n.data.name == leaf).unwrap();
            d.edges.iter().find(|w| w.target == n.id && w.input() == input).map(|w| (w.source.clone(), w.output().to_string()))
        };
        let file = Some((on[0].id.clone(), "file".to_string()));
        assert_eq!(from("channel_send", TRIGGER), file, "the send is tied to the file");
        assert_eq!(from("file_copy", "from"), file, "f is a handle: written to a folder, it is copied");
        assert_eq!(from("store_write", TRIGGER), Some((on[1].id.clone(), "file".to_string())));

        let mut store = MapResolver::new();
        let server = crate::flow::derive_server(&d.nodes, &d.edges, &mut store, "8080", d.unit_settings());
        assert_eq!(server.errors, Vec::<String>::new());
        let labels: Vec<&str> = server.files.iter().map(|f| f.label.as_str()).collect();
        assert_eq!((server.endpoints.len(), labels), (1, vec!["on file drop", "on file drop deleted matching \"*.csv\""]));
        let unit = server.server_hash.as_deref().and_then(holon_core::parse_hash).and_then(|h| store.resolve(&h)).expect("a server");
        let read = holon_core::read_server(unit, &store).unwrap();
        assert_eq!((default_port(&read), read.files.len()), (Some(8080), 2));
        assert!(holon_core::capabilities(unit, &store).contains(holon_core::Capability::FileArrival("drop".into())));
        // A flow of file handlers alone listens on no port.
        let d = compiled("import { flow, on } from \"holon\"\nimport state from \"state\"\nimport drop from \"folder:drop\"\n\nflow(\"f\")\n\non.file.created(drop, (f) => {\n  state.n = f.size\n})\n").doc;
        let server = crate::flow::derive_server(&d.nodes, &d.edges, &mut store, "", d.unit_settings());
        let unit = server.server_hash.as_deref().and_then(holon_core::parse_hash).and_then(|h| store.resolve(&h)).expect("a server");
        assert_eq!(holon_core::read_server(unit, &store).unwrap().port, None);

        // A file's run answers nobody: the reader says so at its return.
        assert_eq!(
            error("import { flow, on } from \"holon\"\nimport a from \"folder:a\"\n\nflow(\"f\")\n\non.file.created(a, (f) => {\n  return 1\n})\n"),
            (7, 10, "a file handler's run answers nobody: return alone ends it".into())
        );
        assert_eq!(
            error("import { flow, on } from \"holon\"\nimport a from \"folder:a\"\n\nflow(\"f\")\n\non.file.created(a, (f) => {\n  const n = f.name\n})\n").2,
            "the handler does nothing: write something in it (a folder, state, a channel)"
        );
        assert_eq!(
            error("import { flow, on } from \"holon\"\nimport state from \"state\"\nimport a from \"folder:a\"\n\nflow(\"f\")\n\non.file.created(a, (f) => {\n  state.a = f\n})\n\non.file.created(a, (g) => {\n  state.b = g\n})\n").2,
            "on file a is written twice: one handler per folder, event and pattern"
        );
        assert!(error("import { flow, on } from \"holon\"\nimport state from \"state\"\nimport a from \"folder:a\"\n\nflow(\"f\")\n\non.file.created(a, (f) => {\n  state.a = f\n}, { matching: \"a**\" })\n").2.contains("isn't a pattern of names"));
    }

    #[test]
    fn routes_respond_and_their_errors() {
        let d = compiled(
            r#"import { flow, route, status } from "holon"

flow("f", { deployment: { port: 8080 } })

route.get("/a", () => status(204))

route.post("/b", (r) => status(201, r.json) ?? status(400), { resumes: "paid" })
"#,
        )
        .doc;
        assert_eq!(leaves(&d), ["request", "respond", "request", "respond"]);
        assert_eq!((d.nodes[1].param("status"), d.nodes[1].data.inputs.len()), ("204", 1));
        assert_eq!((d.nodes[3].param("status"), d.nodes[3].param("missing"), d.nodes[2].param("resume")), ("201", "400", "paid"));
        assert_eq!(d.edges.iter().filter(|w| w.input() == "request").count(), 2, "respond is wired to its request");
        // An answer outside a route, or a second one: the reader says so.
        assert_eq!(
            error("import { flow, respond } from \"holon\"\n\nflow(\"f\", { deployment: { port: 8080 } })\n\nrespond(1)\n"),
            (5, 1, "the top level holds imports, the flow(…) line, handlers, functions and consts of literals: move this into a handler".into())
        );
        let route = |handler: &str| error(&format!("import {{ flow, respond, route, status }} from \"holon\"\n\nflow(\"f\", {{ deployment: {{ port: 8080 }} }})\n\n{handler}\n"));
        assert_eq!(route("route.get(\"/a\", (req) => {\n  return 1\n  return 2\n})"), (7, 3, "nothing after a return runs: remove it".into()));
        assert_eq!(route("route.get(\"/a\", (req) => {\n  const x = 1\n})"), (5, 7, "the route answers nothing: return something (or write something, answered 204)".into()));
        assert_eq!(route("route.get(\"/a\", (req) => respond(1, 2))"), (5, 37, "respond's options are an object: { headers: { … } }".into()));
        assert_eq!(route("route.get(\"/a\", (req) => status(700, 1))"), (5, 33, "a status is a number from 200 to 599".into()));
        assert_eq!(route("route.get(\"/a\", (req) => status(101, 1))"), (5, 33, "a status is a number from 200 to 599".into()), "not an interim one");
        assert_eq!(route("route.get(\"/a\", (req) => status(204, \"x\"))"), (5, 38, "a 204 answers with no body".into()));
        assert_eq!(route("route.get(\"/a\", (req) => {\n  1 + 1\n  return 2\n})"), (6, 3, "a value nobody uses: bind it, or remove it".into()));
        // A write that reads nothing of the request is tied to it by its trigger: a route counts
        // its hits (docs/L4s/triggers-L4.md §3). Past the count's `+`, which can fail (stage 3
        // step 6), on a link that holds the request.
        let d = compiled("import { flow, route } from \"holon\"\nimport state from \"state\"\n\nflow(\"f\", { deployment: { port: 8080 } })\n\nroute.get(\"/a\", (req) => {\n  state.hits = (state.hits ?? 0) + 1\n  return 2\n})\n").doc;
        let into = |to: &str, input: &str| d.edges.iter().find(|w| w.target.starts_with(to) && w.input() == input).unwrap_or_else(|| panic!("{to}'s {input} is wired"));
        let add = into("add", "trigger");
        assert!(add.source.starts_with("request") && add.output() == "request", "{add:?}");
        let tie = into("store_write", "trigger");
        let held = into(&tie.source, "value");
        assert!(tie.source.starts_with("guard") && held.source.starts_with("request") && held.output() == "request", "{tie:?} {held:?}");
        // A value that never touches the request isn't in the route's group: said, not dropped.
        assert_eq!(
            error("import { flow, length, route } from \"holon\"\n\nflow(\"f\", { deployment: { port: 8080 } })\n\nroute.get(\"/a\", (req) => {\n  const n = length([1, 2])\n  return 2\n})\n"),
            (6, 21, "this isn't wired to the route's request, so it isn't part of the route (a route is everything wired to its request): use the request in it, or move it to a flow of its own".into())
        );
        // Shared logic at the top level: the reader keeps it to literals.
        assert_eq!(
            error("import { flow, route } from \"holon\"\n\nflow(\"f\", { deployment: { port: 8080 } })\n\nconst x = 1 + 1\n\nroute.get(\"/a\", () => x)\n"),
            (5, 11, "the top level binds only literals (const limit = 50): put the rest in a handler, or in a function".into())
        );
        // A literal at the top level is placed afresh in each route that uses it.
        let d = compiled(
            r#"import { flow, route } from "holon"

flow("f", { deployment: { port: 8080 } })

const greeting = "hi"

route.get("/a", () => greeting)

route.get("/b", () => greeting)
"#,
        )
        .doc;
        assert_eq!(leaves(&d), ["request", "const", "respond", "request", "const", "respond"]);
    }

    #[test]
    fn folders_read_write_delete_and_list_files_by_name() {
        let d = compiled(
            r#"import { action, flow } from "holon"
import inbox from "folder:inbox"
import out from "folder:out"

flow("f")

export const t = action(() => {
  const t = inbox["a.csv"]
  const l = inbox.list({ prefix: "2026/" })
  out["b.md"] = t
  delete out["old.md"]
  return l
})
"#,
        )
        .doc;
        let mut got = leaves(&d);
        got.retain(|l| l.starts_with("file_"));
        assert_eq!(got, ["file_read", "file_list", "file_write", "file_delete"]);
        let folder = |leaf: &str| d.nodes.iter().find(|n| n.data.name == leaf).unwrap().param("folder").to_string();
        assert_eq!([folder("file_read"), folder("file_list"), folder("file_write"), folder("file_delete")], ["inbox", "inbox", "out", "out"]);
        let route = |handler: &str| error(&format!("import {{ flow, route }} from \"holon\"\nimport inbox from \"folder:inbox\"\nimport notes from \"collection:notes\"\n\nflow(\"f\", {{ deployment: {{ port: 8080 }} }})\n\n{handler}\n"));
        assert_eq!(route("route.get(\"/a\", () => inbox)"), (7, 23, "\"inbox\" is a folder: read it as inbox[name] or inbox.list(…)".into()));
        assert_eq!(route("route.get(\"/a\", () => {\n  inbox = 1\n  return 1\n})"), (8, 3, "\"inbox\" is imported, and stays what it is: give a value of its own a name of its own".into()));
        assert_eq!(route("route.get(\"/a\", () => inbox.move(\"a\"))"), (7, 29, "a folder has no \"move\": get, bytes, put, delete, list, file, serve, lines, slice, copy, create or create_copy".into()));
        assert_eq!(route("route.get(\"/a\", () => notes.file(\"a\"))"), (7, 29, "a collection has no \"file\": get, put, delete or list".into()));
        // A folder without its name.
        let e = error("import { flow, route } from \"holon\"\nimport inbox from \"folder:\"\n\nflow(\"f\", { deployment: { port: 8080 } })\n\nroute.get(\"/a\", () => 1)\n");
        assert_eq!((e.0, e.1), (2, 19));
        assert!(e.2.starts_with("\"folder:\" isn't something a flow imports"), "{}", e.2);
    }

    #[test]
    fn databases_take_their_sql_in_quotes_and_its_values_after_it() {
        let d = compiled(
            r#"import { action, flow } from "holon"
import shop from "database:shop"

flow("f")

export const t = action(() => {
  const rows = shop.query("select id from orders where customer = $1 and total > $2", "ada", 10)
  const first = shop.one("select id from orders")
  shop.exec("update stock set n = n - 1 where sku = $1", rows, { expect: 1 })
  return first
})
"#,
        )
        .doc;
        let node = |leaf: &str| d.nodes.iter().find(|n| n.data.name == leaf).unwrap();
        assert_eq!((node("db_query").param("database"), node("db_exec").param("expect")), ("shop", "1"));
        assert_eq!(node("db_one").param("sql"), "select id from orders");
        let into = |id: &str| d.edges.iter().find(|w| w.target == id && w.target_handle.as_deref() == Some("params")).map(|w| d.nodes.iter().find(|n| n.id == w.source).unwrap().data.name.clone());
        assert_eq!(
            [into(&node("db_query").id), into(&node("db_one").id), into(&node("db_exec").id)],
            [Some("list".into()), Some("const".into()), Some("append".into())],
            "its values wired as a list"
        );
        let error = |body: &str| {
            let src = "import { action, flow } from \"holon\"\nimport shop from \"database:shop\"\n\nflow(\"f\")\n\nexport const t = action(() => {\nBODY\n})\n";
            error(&src.replace("BODY", body)).2
        };
        assert_eq!(error("  return shop.query(\"select id from t where a = $1 and b = $2\", 1)"), "the SQL takes 2 values, for $1 to $2; 1 given");
        assert_eq!(
            error("  const q = \"select a from t\"\n  return shop.query(q)"),
            "the SQL is written in quotes, as it is: its tables are the permission, and values go after it as $1, $2, …, never into it"
        );
        assert!(error("  return shop.query(\"drop table t\")").starts_with("this SQL can't be sent: a read is a select"));
        assert!(error("  shop.exec(\"delete from t; delete from u\")").contains("more than one statement"));
        assert_eq!(error("  return shop.query(\"select 1\")"), "this SQL reads no table: what it selects, the flow can compute itself");
        // A query has no options: what follows its SQL are its values.
        assert_eq!(error("  return shop.query(\"select a from t\", { expect: 1 })"), "the SQL takes no values; 1 given");
        assert_eq!(error("  shop.exec(\"delete from t\", { expect: -1 })"), "expect: is how many rows it must change, a whole number");
        assert_eq!(error("  return shop.pick(\"a\")"), "a database has no \"pick\": query, one or exec (SQL), or find, find_one, insert, update or delete (a document database)");
        assert_eq!(error("  return shop"), "\"shop\" is a database: read it as shop.query(\"select …\") or shop.one(…)");
        assert_eq!(error("  shop = 1"), "\"shop\" is imported, and stays what it is: give a value of its own a name of its own");
    }

    #[test]
    fn document_calls_freeze_their_records_and_wire_each_computed_value_as_a_hole() {
        let d = compiled(
            r#"import { flow, route } from "holon"
import notes from "database:notes"

flow("f", { deployment: { port: 8080 } })

route.post("/n/:who", (req) => {
  const mine = notes.find(
    "notes",
    { owner: req.params.who, state: { "$in": ["open", req.json.also] } },
    { sort: { at: -1 }, limit: 20 },
  )
  const one = notes.find_one("notes")
  notes.insert("notes", { owner: req.params.who, text: req.json.text, tags: ["new"], pinned: false })
  notes.update(
    "notes",
    { _id: { "$oid": req.json.id } },
    { "$set": { text: req.json.text }, "$inc": { edits: 1 } },
    { expect: 1 },
  )
  notes.delete("notes", { owner: req.params.who, done: true })
  return { mine, one }
})
"#,
        )
        .doc;
        let node = |leaf: &str| d.nodes.iter().find(|n| n.data.name == leaf).unwrap();
        let find = node("db_find");
        assert_eq!(
            (find.param("collection"), find.param("filter"), find.param("sort"), find.param("limit")),
            ("notes", r#"{"owner":$1,"state":{"$in":["open",$2]}}"#, r#"{"at":-1}"#, "20")
        );
        assert_eq!(node("db_find_one").param("filter"), "{}", "a find with no filter finds everything");
        assert_eq!(node("db_insert").param("document"), r#"{"owner":$1,"text":$2,"tags":["new"],"pinned":false}"#);
        let update = node("db_update");
        assert_eq!((update.param("filter"), update.param("update"), update.param("expect")), (r#"{"_id":{"$oid":$1}}"#, r#"{"$set":{"text":$2},"$inc":{"edits":1}}"#, "1"));
        assert_eq!(node("db_delete").param("filter"), r#"{"owner":$1,"done":true}"#);
        let into = |id: &str| d.edges.iter().find(|w| w.target == id && w.target_handle.as_deref() == Some("params")).map(|w| d.nodes.iter().find(|n| n.id == w.source).unwrap().data.name.clone());
        assert_eq!([into(&find.id), into(&node("db_find_one").id), into(&node("db_delete").id)], [Some("list".into()), Some("const".into()), Some("append".into())]);
        let error = |body: &str| {
            let src = "import { action, flow } from \"holon\"\nimport notes from \"database:notes\"\n\nflow(\"f\")\n\nexport const t = action(() => {\nBODY\n})\n";
            error(&src.replace("BODY", body)).2
        };
        assert_eq!(error("  const c = \"notes\"\n  return notes.find(c)"), "the collection is written in quotes, as it is: it is the permission");
        assert!(error("  return notes.find(\"holon_claims\")").starts_with("a collection is letters"));
        assert!(error("  const f = { a: 1 }\n  return notes.find(\"notes\", f)").starts_with("a document call's filter, update, document and sort are records written in the call"));
        assert!(error("  const f = { a: 1 }\n  return notes.find(\"notes\", { ...f, a: 1 })").contains("a spread would let the data choose its fields"));
        assert!(error("  return notes.find(\"notes\", { \"$where\": \"1\" })").contains("runs code on the database's server"));
        assert!(error("  notes.update(\"notes\", { a: 1 }, { a: 2 })").contains("isn't an update operator"));
        assert!(error("  notes.insert(\"notes\", { \"$set\": 1 })").contains("is an operator"));
        assert_eq!(error("  return notes.find(\"notes\", {}, { sort: { at: 2 } })"), "this sort can't be sent: a sort's fields are each 1 or -1, written as they are: \"at\" isn't");
        assert_eq!(error("  const k = 1\n  return notes.find(\"notes\", {}, { sort: { at: k } })"), "a sort is the flow's: each field is 1 or -1, as written");
        assert_eq!(error("  return notes.find(\"notes\", {}, { limit: 0 })"), "limit: is how many documents at most, a whole number from 1 to 100000");
        assert_eq!(error("  notes.delete(\"notes\")"), "notes.delete takes the collection, then its filter");
        assert_eq!(error("  notes.update(\"notes\", {})"), "notes.update takes the collection, then its filter, then its update");
        // Options a call doesn't take are read as one more record, which it doesn't take either.
        assert_eq!(error("  return notes.find_one(\"notes\", {}, { limit: 1 })"), "notes.find_one takes the collection, then its filter");
        assert_eq!(error("  notes.insert(\"notes\", {}, { expect: 1 })"), "notes.insert takes the collection, then its document");
    }

    #[test]
    fn folders_hand_out_handles_lines_and_slices_and_copy_by_handle() {
        let d = compiled(
            r#"import { action, flow } from "holon"
import archive from "folder:archive"
import logs from "folder:logs"

flow("f")

export const t = action(() => {
  const h = logs.file("app.log")
  const last = logs.lines("app.log", { from: -10, limit: 10 })
  const start = logs.slice("app.log", { offset: 0, length: 64 })
  archive["app.log"] = h
  archive.copy("b.log", h)
  archive["c.log"] = start
  return last
})
"#,
        )
        .doc;
        let mut got = leaves(&d);
        got.retain(|l| l.starts_with("file_"));
        assert_eq!(got, ["file_handle", "file_lines", "file_slice", "file_copy", "file_copy", "file_write"], "a handle written is a copy; a text, a write");
        let lines = d.nodes.iter().find(|n| n.data.name == "file_lines").unwrap();
        assert_eq!((lines.param("folder"), lines.param("limit")), ("logs", "10"));
        let first = compiled("import { action, flow } from \"holon\"\nimport logs from \"folder:logs\"\n\nflow(\"f\")\n\nexport const t = action(() => logs.lines(\"a\"))\n").doc;
        assert!(first.nodes.iter().any(|n| n.data.name == "file_lines"), "from the first line: from is optional");
        // Writes that never replace a file.
        let d = compiled(
            r#"import { action, flow } from "holon"
import out from "folder:out"

flow("f")

export const t = action(() => {
  const h = out.file("a")
  out.create("b.txt", "text")
  out.create_copy("c", h)
})
"#,
        )
        .doc;
        let got = leaves(&d);
        assert!(got.contains(&"file_create".to_string()) && got.contains(&"file_create_copy".to_string()), "{got:?}");
    }

    /// `site.serve(name)` is a route's answer: the file's handle, served. It answers alone, in a
    /// `respond` with headers, with a status, or falling back to another file.
    #[test]
    fn a_folder_serves_its_files_as_a_routes_answer() {
        let d = compiled(
            r#"import { flow, respond, route, status } from "holon"
import site from "folder:site"

flow("f")

route.get("/assets/*file", (req) => site.serve(`assets/${req.params.file}`))

route.get("/down", () => respond(site.serve("a.zip"), { headers: { "content-disposition": "attachment" } }))

route.get("/gone", () => status(410, site.serve("410.html")))

route.get("/*path", (req) => site.serve(req.params.path) ?? site.serve("index.html"))
"#,
        )
        .doc;
        let serves: Vec<_> = d.nodes.iter().filter(|n| n.data.name == "file_serve").collect();
        assert_eq!(serves.len(), 5);
        for s in &serves {
            assert_eq!(s.param("folder"), "site");
            let from = d.edges.iter().find(|w| w.target == s.id && w.input() == "file").expect("a handle");
            let handle = d.nodes.iter().find(|n| n.id == from.source).unwrap();
            assert_eq!((handle.data.name.as_str(), handle.param("folder")), ("file_handle", "site"), "each its own handle");
        }
        let error = |line: &str| error(&format!("import {{ flow, route }} from \"holon\"\nimport site from \"folder:site\"\n\nflow(\"f\")\n\nroute.get(\"/\", () => {line})\n")).2;
        assert_eq!(error("site.serve()"), "site.serve takes the file's name: return site.serve(\"index.html\")");
        assert_eq!(error("site.serve(\"a\", \"b\")"), "site.serve takes the file's name: return site.serve(\"index.html\")");
        assert!(error("site.serves(\"a\")").contains("file, serve, lines"));
    }

    /// A file handler reads the file that started its run by its handle, and sends a file on by
    /// handle: the server streams the bytes, which never pass through the flow.
    #[test]
    fn a_file_handler_sends_a_file_by_handle() {
        let d = compiled(
            r#"import { flow, on } from "holon"
import inbox from "folder:inbox"
import files from "host:files.example.com"

flow("f")

on.file.created(inbox, async (f) => {
  const h = inbox.file(f.name)
  const r = await files.put("/up", { file: h })
})
"#,
        )
        .doc;
        let mut got = leaves(&d);
        got.retain(|l| l != "const" && l != "field");
        // An upload is a request, which can fail (S2 3a): outside a try, the run's (`uncaught`).
        // So is the handle's read (S2 4): the line below it is tied past it (`has_value`, `not`,
        // `guard`), and the run's failure is the first of the two (`coalesce`).
        assert_eq!(got, ["on_file", "file_handle", "http_upload", "has_value", "not", "guard", "coalesce", "uncaught"]);
        let on = d.nodes.iter().find(|n| n.data.name == "on_file").unwrap();
        assert_eq!(on.param("folder"), "inbox", "the handler names the folder it watches");
        let upload = d.nodes.iter().find(|n| n.data.name == "http_upload").unwrap();
        assert_eq!((upload.param("method"), upload.param("host")), ("PUT", "files.example.com"));
        assert_eq!(
            error(
                r#"import { flow, on } from "holon"
import a from "folder:a"
import h from "host:h.example.com"

flow("f")

on.file.created(a, async (f) => {
  const x = a.file("x")
  const r = await h.put("/", { body: "t", file: x })
})
"#
            )
            .2,
            "a call sends a body or a file, not both"
        );
    }

    /// A secret is read only by its import (docs/L4s/declared-names-L4.md §4):
    /// `import tok from "secret:tok"`, with `{ optional: "true" }` for one the flow can do without.
    #[test]
    fn a_secret_is_read_by_its_import() {
        let signs = |import: &str| {
            compiled(&format!("import {{ flow, hmac_sha256, route }} from \"holon\"\n{import}\n\nflow(\"f\", {{ deployment: {{ port: 8200 }} }})\n\nroute.post(\"/a\", (req) => hmac_sha256(tok, req.body))\n"))
        };
        let d = signs("import tok from \"secret:tok\"").doc;
        assert_eq!(d.nodes.iter().find(|n| n.data.name == "secret").unwrap().param("name"), "tok");
        // The optional one is the same deploy setting.
        let s = signs("import tok from \"secret:tok\" with { optional: \"true\" }").doc.server.unwrap();
        assert_eq!(s.requirements.unwrap().optional.unwrap(), ["SecretRead(\"tok\")"]);
        // A secret not imported is a name like any other unknown one.
        assert_eq!(error("import { flow, route } from \"holon\"\n\nflow(\"f\", { deployment: { port: 8200 } })\n\nroute.get(\"/a\", (req) => tok)\n"), (5, 26, "unknown name \"tok\"".into()));
        // A function reads with the flow's imports.
        compiled(
            r#"import { action, flow, hmac_sha256 } from "holon"
import tok from "secret:tok"

flow("f")

function signed(t) {
  return hmac_sha256(tok, t)
}

export const t = action(() => signed("a"))
"#,
        );
        // An import nothing reads compiles.
        compiled("import { action, flow } from \"holon\"\nimport unused from \"secret:unused\"\n\nflow(\"f\")\n\nexport const t = action(() => 1)\n");
    }

    #[test]
    fn names_collections_and_state_errors() {
        let route = |head: &str, handler: &str| error(&format!("import {{ flow, route{head} }} from \"holon\"\n\nflow(\"f\", {{ deployment: {{ port: 8000 }} }})\n\n{handler}\n"));
        assert_eq!(route("", "route.get(\"/a\", () => y)"), (5, 23, "unknown name \"y\"".into()));
        assert_eq!(route(", clock", "route.get(\"/a\", () => clock)"), (5, 23, "\"clock\" is a leaf: call it, clock(…)".into()));
        // A collection not imported: unknown to read, refused to write.
        assert_eq!(route("", "route.get(\"/a\", () => notes[1])"), (5, 23, "unknown name \"notes\"".into()));
        assert_eq!(route("", "route.post(\"/a\", (req) => {\n  notes[1] = 2\n})"), (6, 3, "\"notes\" isn't a local of this handler: only state, a collection, a folder or a local is written".into()));
        assert_eq!(route("", "route.get(\"/a\", () => notes.list())"), (5, 23, "unknown name \"notes\"".into()));
        assert_eq!(
            error("import { flow, route } from \"holon\"\nimport notes from \"collection:notes\"\n\nflow(\"f\", { deployment: { port: 8000 } })\n\nroute.get(\"/a\", () => notes)\n"),
            (6, 23, "\"notes\" is a collection: read it as notes[key] or notes.list(…)".into())
        );
        assert_eq!(
            error("import { flow, route } from \"holon\"\nimport api from \"host:h\"\n\nflow(\"f\", { deployment: { port: 8000 } })\n\nroute.get(\"/a\", async () => await api.fetch(\"/p\"))\n"),
            (6, 39, "http has no \"fetch\": get, post, put, patch, delete or head".into())
        );
        assert_eq!(route(", subtract", "route.get(\"/a\", () => subtract(1))"), (5, 23, "\"subtract\": the input \"b\" can't be left out".into()));
        assert_eq!(route(", subtract", "route.get(\"/a\", () => subtract(1, 2, 3))"), (5, 38, "\"subtract\" takes 2 inputs, 3 given".into()));
        assert_eq!(
            route(", hmac_sha256", "route.get(\"/a\", () => hmac_sha256(\"k\", \"m\", { encoding: 1 + 1 }))"),
            (5, 57, "a param is a fixed value: a number, a duration, text in quotes, true or false, or a word".into())
        );
        assert_eq!(route(", request", "route.get(\"/a\", () => request())"), (5, 23, "a route's handler takes its request: route.get(\"/path\", (req) => …)".into()));
        // A function written in place outside map and reduce: the reader says where it goes.
        assert_eq!(
            route("", "route.get(\"/a\", () => {\n  const x = (a) => a\n  return x\n})"),
            (6, 13, "a function written in place goes to a list's method that takes one, xs.map((x) => …), xs.filter((x) => …); define the others at the top level".into())
        );
    }

    #[test]
    fn settings_and_spans_come_through() {
        let got = compiled(
            r#"import { flow, route } from "holon"
import k from "secret:k" with { optional: "true" }
import c from "collection:c"

flow("f", { deployment: { port: 8200, allowed_origins: ["https://a.example", "*"] } })

route.get("/x", () => {
  const x = 1
  return x
})
"#,
        );
        let s = got.doc.server.unwrap();
        assert_eq!((s.port.as_str(), s.browsers.as_deref()), ("8200", Some("https://a.example *")));
        assert_eq!(s.requirements.unwrap().optional.unwrap(), ["SecretRead(\"k\")"]);
        assert_eq!(got.name.as_deref(), Some("f"));
        let node = got.doc.nodes.iter().find(|n| n.data.name == "const").unwrap();
        assert_eq!(node.extra["source"], json!({ "line": 8, "col": 13, "endLine": 8, "endCol": 14 }));
        assert_eq!(got.names[&node.id], "x");
    }

    /// What a flow's server unit holds of its settings, its `tags`, the keys it `taint`s and those
    /// it `never_keep`s, lowers into the settings (tags sorted, keys as written) and into the server
    /// unit as a frozen param, which a flow without them hasn't, and onto no node; core reads it
    /// back. Each mistake is said where it is (a key in both lists where it is tainted), and
    /// settings a canvas holds are held to the same rules.
    /// The port a server unit's block gives as its default (a unit holds no port of its own).
    fn default_port(read: &holon_core::Server) -> Option<u16> {
        read.deployment.as_deref().and_then(crate::deployment::Deployment::from_param).and_then(|d| d.port()).and_then(|p| u16::try_from(p).ok())
    }

    #[test]
    fn unit_settings_lower_into_the_settings_and_the_server_unit() {
        let text = |field: &str| format!("import {{ flow, route }} from \"holon\"\n\nflow(\"f\", {{ deployment: {{ port: 8200 }}{field} }})\n\nroute.get(\"/x\", () => 1)\n");
        let unit_of = |doc: &FlowDocument| {
            let mut store = MapResolver::new();
            let server = derive_server(&doc.nodes, &doc.edges, &mut store, "8200", doc.unit_settings());
            let unit = store.resolve(&parse_hash(server.server_hash.as_deref().expect("a server")).unwrap()).unwrap().clone();
            let read = holon_core::read_server(&unit, &store).unwrap();
            (unit, read)
        };
        let held = |name: &str, s: UnitSettings<'_>| match name {
            "tags" => s.tags.to_vec(),
            "taint" => s.taint.to_vec(),
            _ => s.never_keep.to_vec(),
        };
        let read_back = |name: &str, s: &holon_core::Server| match name {
            "tags" => s.tags.clone(),
            "taint" => s.taint.clone(),
            _ => s.never_keep.clone(),
        };
        let plain = compiled(&text("")).doc;
        let (plain_unit, read) = unit_of(&plain);
        assert!(
            plain_unit.params.iter().all(|p| !["tags", "taint", "never_keep"].contains(&p.name())) && read.tags.is_empty() && read.taint.is_empty() && read.never_keep.is_empty(),
            "no params without them"
        );
        for (name, field, as_held, param) in [
            ("tags", ", tags: [\"payments\", \"ops-2\"]", ["ops-2", "payments"], "ops-2 payments"),
            ("taint", ", taint: [\"x-api-key\", \"number\"]", ["x-api-key", "number"], "x-api-key number"),
            ("never_keep", ", never_keep: [\"pin\", \"cvc\"]", ["pin", "cvc"], "pin cvc"),
        ] {
            let doc = compiled(&text(field)).doc;
            assert_eq!(held(name, doc.unit_settings()), as_held, "{name}: the settings");
            let (unit, read) = unit_of(&doc);
            assert_eq!(unit.params.iter().find(|p| p.name() == name).and_then(|p| p.value()), Some(param), "{name}: the unit's param");
            assert_eq!(read_back(name, &read), as_held, "{name}: as core reads it");
            assert_ne!(hash_of(&doc), hash_of(&plain), "{name}: a change to the unit");
            assert!(doc.nodes.iter().all(|n| n.param(name).is_empty()), "{name}: on no node");
        }
        let (tags, taint) = ("tags are in quotes: tags: [\"payments\"]", "taint lists keys in quotes: taint: [\"x-api-key\", \"number\"]");
        let never = "never_keep lists keys in quotes: never_keep: [\"cvc\", \"pin\"]";
        for (field, col, said) in [
            (", tags: [\"Payments\"]", 48, "\"Payments\" isn't a tag: lowercase letters, digits and -, up to 40 of them"),
            (", tags: [\"\"]", 48, "\"\" isn't a tag: lowercase letters, digits and -, up to 40 of them"),
            (", tags: [\"a\", \"a\"]", 53, "\"a\" is tagged once"),
            (", tags: [name]", 48, tags),
            (", tags: [...more]", 48, tags),
            (", tags: \"payments\"", 47, tags),
            (", taint: [\"a b\"]", 49, "\"a b\" isn't a key: a name of up to 128 characters, no spaces"),
            (", taint: [\"\"]", 49, "\"\" isn't a key: a name of up to 128 characters, no spaces"),
            (", taint: [\"number\", \"number\"]", 59, "\"number\" is tainted once"),
            (", taint: [name]", 49, taint),
            (", taint: \"number\"", 48, taint),
            (", never_keep: [\"a b\"]", 54, "\"a b\" isn't a key: a name of up to 128 characters, no spaces"),
            (", never_keep: [\"cvc\", \"cvc\"]", 61, "\"cvc\" is listed once"),
            (", never_keep: [name]", 54, never),
            (", never_keep: \"cvc\"", 53, never),
            // A key in both lists: said where it is tainted, the one to take out.
            (", taint: [\"number\", \"cvc\"], never_keep: [\"cvc\"]", 59, "\"cvc\" is never kept, so it needn't be tainted too"),
            (", never_keep: [\"cvc\"], taint: [\"cvc\"]", 70, "\"cvc\" is never kept, so it needn't be tainted too"),
        ] {
            assert_eq!(error(&text(field)), (3, col, said.to_string()), "{field}");
        }
        assert_eq!(error(&text(", labels: []")).2, "a flow's settings are deployment, taint, never_keep and tags, not \"labels\"");
        // Keys a canvas's settings hold (the editor's deploy panel writes them) are checked the same.
        for (list, more, said) in [
            ("taint", "a b", "\"a b\" isn't a key to taint: a name of up to 128 characters, no spaces"),
            ("taint", "number", "\"number\" is tainted once"),
            ("never_keep", "a b", "\"a b\" isn't a key to never keep: a name of up to 128 characters, no spaces"),
            ("never_keep", "cvc", "\"cvc\" is listed once"),
            ("never_keep", "number", "\"number\" is never kept, so it needn't be tainted too"),
        ] {
            let mut doc = compiled(&text(", taint: [\"number\"], never_keep: [\"cvc\"]")).doc;
            let settings = doc.server.as_mut().unwrap();
            if list == "taint" {
                settings.taint.push(more.into())
            } else {
                settings.never_keep.push(more.into())
            }
            assert_eq!(derive_server(&doc.nodes, &doc.edges, &mut MapResolver::new(), "8200", doc.unit_settings()).errors, [said], "{list} {more}");
        }
    }

    /// **Guards:** a flow that never keeps a key and waits (`await event`, `await approval`) is
    /// refused where it waits, saying why and that it is a limit for now; a canvas whose settings
    /// say so is refused at each handler that waits; the same flow without `never_keep` lowers.
    /// **Why:** a waiting run is stored whole until it goes on (durable.rs), what it holds under
    /// the key with it: the record's guard by place doesn't reach that store yet (stage B).
    /// **If it fails:** a flow with `never_keep` deploys a wait, and a CVC lies in the waiting
    /// run's store until it goes on, against what the setting says.
    #[test]
    fn a_flow_that_never_keeps_a_key_cant_wait_yet() {
        let src = |never: &str, wait: &str| {
            format!(
                "import {{ action, approval, event, flow, route }} from \"holon\"\n\nflow(\"f\", {{ deployment: {{ port: 8200 }}{never} }})\n\nroute.post(\"/a\", (req) => pay(req.json))\n\nexport const pay = action(async (order) => {{\n  const d = await {wait}\n  return d\n}})\n"
            )
        };
        let said = crate::flow::never_keep_waits("cvc");
        assert!(said.contains("can't wait yet") && said.contains("for now"), "{said}");
        for wait in ["event(\"paid\")", "approval(\"payout\")"] {
            let plain = compiled(&src("", wait)).doc;
            assert_eq!(error(&src(", never_keep: [\"cvc\"]", wait)), (8, 13, said.clone()), "{wait}");
            // A canvas: its handler that waits is named.
            let mut doc = plain.clone();
            doc.server.as_mut().unwrap().never_keep = vec!["cvc".into()];
            let errors = derive_server(&doc.nodes, &doc.edges, &mut MapResolver::new(), "8200", doc.unit_settings()).errors;
            assert_eq!(errors, [format!("action pay: {said}")], "{wait}");
            let errors = derive_server(&plain.nodes, &plain.edges, &mut MapResolver::new(), "8200", plain.unit_settings()).errors;
            assert!(errors.is_empty(), "{wait}: {errors:?}");
        }
    }

    /// What a flow's server unit holds of its settings is in its unit only when it has some: of the
    /// samples, only the tagged one's, the tainted ones' and those whose deployment block says
    /// more than the port are not what they are without.
    #[test]
    fn only_a_samples_unit_with_settings_moves() {
        let mut moved = vec![];
        for (name, src) in sample_texts() {
            let doc = compiled(src).doc;
            let mut store = MapResolver::new();
            text::restore(&doc, &mut store, &Names::new());
            let port = doc.server.as_ref().map(|s| s.port.clone()).unwrap_or_default();
            let with = flow_unit(&doc.nodes, &doc.edges, &mut store, &port, doc.unit_settings()).unwrap_or_else(|e| panic!("{name}: {e}"));
            if with != flow_unit(&doc.nodes, &doc.edges, &mut store, &port, UnitSettings::default()).unwrap() {
                moved.push(name);
            }
        }
        assert_eq!(moved, ["card-vault", "card-check", "rolling-log", "marketplace", "chess", "approved-payout"]);
    }

    #[test]
    fn the_natural_samples_derive_the_same_routes_as_the_builders() {
        // The tour's own spellings (interpolation): same routes and manifest shape.
        let hello = compiled("import { flow, route } from \"holon\"\n\nflow(\"hello-api\", { deployment: { port: 8101 } })\n\nroute.get(\"/hello/:name\", (req) => `Hello, ${req.params.name}`)\n");
        let mut store = MapResolver::new();
        let d = derive_server(&hello.doc.nodes, &hello.doc.edges, &mut store, "8101", hello.doc.unit_settings());
        assert!(d.errors.is_empty(), "{:?}", d.errors);
        assert_eq!(d.endpoints.iter().map(|e| (e.method.as_str(), e.path.as_str())).collect::<Vec<_>>(), [("GET", "/hello/:name")]);
        assert_eq!(leaves(&hello.doc), ["request", "const", "field", "as_text", "concat", "respond"]);
    }

    /// The function `pick` of a text, as core evaluates it, given `op` and `v`.
    fn picked(src: &str, op: Option<holon_core::Value>, v: Option<holon_core::Value>) -> Option<holon_core::Value> {
        let doc = compiled(src).doc;
        let mut store = MapResolver::new();
        text::restore(&doc, &mut store, &Names::new());
        let hash = doc.nodes.iter().find_map(|n| match &n.data.body {
            crate::canvas::PlacedBody::Composite { hash } => Some(hash.clone()),
            _ => None,
        });
        let (_, unit) = crate::composites::resolve(&store, &hash.expect("pick is placed")).unwrap();
        let inputs: Vec<Option<holon_core::Value>> = unit.inputs.iter().map(|p| if p.name == "op" { op.clone() } else { v.clone() }).collect();
        holon_core::eval(unit, &inputs, &store).into_vec().remove(0)
    }

    /// **Guards:** a step that can fail in a write's key (a calculation, a comparison) is made
    /// only where the write is reached, as JavaScript makes it: not under an `if` not taken, nor
    /// below a `return` taken; where the write is reached it fails the run.
    /// **Why:** stage 3 step 6: tidewheel's `inputs[`…${Math.floor(random * 1000000000)}`] = …`,
    /// in an `if` below a `return`, had its key made on every path, and the multiplication's
    /// failure answered requests the `return` answered 400 (a read of a part there was held to
    /// the write's conditions since step 4).
    /// **If it fails:** the body sent, and what the route answered.
    #[test]
    fn a_step_in_a_writes_key_is_made_only_where_the_write_is_reached() {
        let src = "import { flow, route, status } from \"holon\"\nimport marks from \"collection:marks\"\n\nflow(\"f\", { deployment: { port: 8000 } })\n\nroute.post(\"/\", (req) => {\n  if (req.json.stop) return status(400)\n  const n = req.json.n\n  if (req.json.go) {\n    marks[`a${n * 2}`] = 1\n    marks[`b${n > 1}`] = 2\n  }\n  return \"end\"\n})\n";
        let doc = compiled(src).doc;
        let mut store = MapResolver::new();
        text::restore(&doc, &mut store, &Names::new());
        let server = crate::flow::derive_server(&doc.nodes, &doc.edges, &mut store, "8000", doc.unit_settings());
        let unit = store.resolve(&parse_hash(&server.endpoints[0].hash).unwrap()).unwrap();
        // A key that reads no part (a local, as tidewheel's): where `n` is missing its steps fail,
        // which the first two requests, whose writes aren't reached, never see. JavaScript writes
        // `aNaN` and `bfalse` for the last; a flow has no NaN, and a calculation that can't be
        // made fails (decision 8).
        // (`stop` and `go` given: a condition that is missing runs neither branch, §6.4.)
        for (body, status) in [(r#"{"stop":true,"go":true}"#, 400.0), (r#"{"stop":false,"go":false}"#, 200.0), (r#"{"stop":false,"go":true,"n":2}"#, 200.0), (r#"{"stop":false,"go":true}"#, 500.0)] {
            let out = holon_core::eval(unit, &[Some(crate::golden::request("POST", "/", body))], &store).into_vec();
            let answered = match out.first().cloned().flatten() {
                Some(holon_core::Value::Record(r)) => r.get("status").cloned(),
                _ => None,
            };
            assert_eq!(answered, Some(holon_core::Value::Number(status)), "{body}: {out:?}");
        }
    }

    /// **Guards:** a name bound under a condition (a step that can fail in a branch of its value)
    /// and read by nothing leaves no step of its own in a handler, so a flow holding one deploys;
    /// in a function, the same name returned is its answer.
    /// **Why:** stage 3 step 6: the reached grid's `const got = notes[k] === "v" ? rec(k) : 0`,
    /// `got` never read, once `rec`'s `++` could fail: the name's hold and the route's link past
    /// `rec` were two guards nothing read, twins the deploy refused ("the same value is computed
    /// twice and never used"). A function's answer is wired out once its body ends, so its hold
    /// is read then.
    /// **If it fails:** the refusal, or the body sent and what the route answered.
    #[test]
    fn a_name_bound_under_a_condition_and_never_read_leaves_no_step() {
        let src = "import { flow, route } from \"holon\"\nimport state from \"state\"\nimport notes from \"collection:notes\"\n\nflow(\"f\", { deployment: { port: 8000 } })\n\nfunction rec(x) {\n  ++state.f\n  return x + \"!\"\n}\n\nfunction f(k, c) {\n  const got = c ? rec(k) : 0\n  return got\n}\n\nroute.post(\"/\", (req) => {\n  if (req.json.stop) return \"stopped\"\n  const got = notes[req.json.k] === \"v\" ? rec(req.json.k) : 0\n  return f(req.json.k, req.json.c)\n})\n";
        crate::agent::plan(src).unwrap_or_else(|e| panic!("{e}"));
        let doc = compiled(src).doc;
        let mut store = MapResolver::new();
        text::restore(&doc, &mut store, &Names::new());
        let server = crate::flow::derive_server(&doc.nodes, &doc.edges, &mut store, "8000", doc.unit_settings());
        let unit = store.resolve(&parse_hash(&server.endpoints[0].hash).unwrap()).unwrap();
        let (text, number) = (|s: &str| holon_core::Value::Text(s.into()), holon_core::Value::Number);
        for (body, answer) in [(r#"{"stop":true}"#, text("stopped")), (r#"{"stop":false,"k":"a","c":true}"#, text("a!")), (r#"{"stop":false,"k":"a","c":false}"#, number(0.0))] {
            let out = holon_core::eval(unit, &[Some(crate::golden::request("POST", "/", body))], &store).into_vec();
            let answered = match out.first().cloned().flatten() {
                Some(holon_core::Value::Record(r)) => r.get("body").cloned(),
                _ => None,
            };
            assert_eq!(answered, Some(answer), "{body}: {out:?}");
        }
    }

    /// **Guards:** `&&` and `||` give the side that decides, whatever its kind, as JavaScript's
    /// do: `name || "anonymous"` falls back where the name is missing, `null` or empty, `a && b`
    /// gives `a` where it counts as false and `b` where it counts as true, and what follows the
    /// side that decides isn't made; the text is written back as written.
    /// **Why:** stage 3, the owner 2026-12-22 ("As JavaScript"): they took true or false only, a
    /// literal after `||` was refused with "use `??`", and a side of another kind left them with
    /// no value.
    /// **If it fails:** the body sent, and what the route answered.
    #[test]
    fn and_and_or_give_the_side_that_decides() {
        let src = "import { flow, route } from \"holon\"\n\nflow(\"f\", { deployment: { port: 8000 } })\n\nroute.post(\"/\", (req) => ({\n  name: req.json.name || \"anonymous\",\n  both: req.json.a && req.json.b,\n  more: req.json.ok || req.json.n * 2,\n}))\n";
        crate::lang::compile(src).unwrap_or_else(|e| panic!("{e}"));
        let doc = compiled(src).doc;
        let mut store = MapResolver::new();
        text::restore(&doc, &mut store, &Names::new());
        let server = crate::flow::derive_server(&doc.nodes, &doc.edges, &mut store, "8000", doc.unit_settings());
        let unit = store.resolve(&parse_hash(&server.endpoints[0].hash).unwrap()).unwrap();
        let (text, number) = (|s: &str| holon_core::Value::Text(s.into()), holon_core::Value::Number);
        let answer = |fields: Vec<(&str, holon_core::Value)>| Some(holon_core::Value::Record(fields.into_iter().map(|(k, v)| (k.to_string(), v)).collect()));
        for (body, said) in [
            (r#"{"name":"","a":"yes","b":5,"ok":true}"#, answer(vec![("name", text("anonymous")), ("both", number(5.0)), ("more", holon_core::Value::Boolean(true))])),
            (r#"{"name":"ann","a":0,"b":5,"ok":false,"n":2}"#, answer(vec![("name", text("ann")), ("both", number(0.0)), ("more", number(4.0))])),
            (r#"{"name":null,"a":"","b":5,"ok":"x"}"#, answer(vec![("name", text("anonymous")), ("both", text("")), ("more", text("x"))])),
            (r#"{"a":[],"b":"b","ok":"x"}"#, answer(vec![("name", text("anonymous")), ("both", text("b")), ("more", text("x"))])),
        ] {
            let out = holon_core::eval(unit, &[Some(crate::golden::request("POST", "/", body))], &store).into_vec();
            let answered = match out.first().cloned().flatten() {
                Some(holon_core::Value::Record(r)) => r.get("body").cloned(),
                _ => None,
            };
            assert_eq!(answered, said, "{body}: {out:?}");
        }
        // `ok` counts as false, so `n * 2` is made, and with `n` missing it can't be: the run fails.
        let out = holon_core::eval(unit, &[Some(crate::golden::request("POST", "/", r#"{"ok":0}"#))], &store).into_vec();
        let status = match out.first().cloned().flatten() {
            Some(holon_core::Value::Record(r)) => r.get("status").cloned(),
            _ => None,
        };
        assert_eq!(status, Some(number(500.0)), "{out:?}");
    }

    /// **Guards:** `-x` with `x` missing, null or not a number fails, in words that say what was
    /// written ("cannot negate nothing"), and with a number gives it with its sign turned, `-0`
    /// for `0`.
    /// **Why:** stage 3, the owner 2026-12-22 ("Use \"cannot negate\""): `-x` was `x * -1`, and
    /// its failure read "cannot multiply nothing and a number" where no multiplication was written.
    /// **If it fails:** the body sent, and what the route answered.
    #[test]
    fn a_negation_that_cannot_be_made_says_so() {
        let src = "import { flow, route } from \"holon\"\n\nflow(\"f\", { deployment: { port: 8000 } })\n\nroute.post(\"/\", (req) => {\n  try {\n    return { n: -req.json.n }\n  } catch (e) {\n    return e.message\n  }\n})\n";
        crate::lang::compile(src).unwrap_or_else(|e| panic!("{e}"));
        let doc = compiled(src).doc;
        let mut store = MapResolver::new();
        text::restore(&doc, &mut store, &Names::new());
        let server = crate::flow::derive_server(&doc.nodes, &doc.edges, &mut store, "8000", doc.unit_settings());
        let unit = store.resolve(&parse_hash(&server.endpoints[0].hash).unwrap()).unwrap();
        let text = |s: &str| holon_core::Value::Text(s.into());
        let number = |n: f64| Some(holon_core::Value::Record([("n".to_string(), holon_core::Value::Number(n))].into_iter().collect()));
        for (body, said) in [
            (r#"{"n":2}"#, number(-2.0)),
            (r#"{"n":-0.5}"#, number(0.5)),
            (r#"{}"#, Some(text("cannot negate nothing"))),
            (r#"{"n":null}"#, Some(text("cannot negate null"))),
            (r#"{"n":"2"}"#, Some(text("cannot negate a text"))),
        ] {
            let out = holon_core::eval(unit, &[Some(crate::golden::request("POST", "/", body))], &store).into_vec();
            let answered = match out.first().cloned().flatten() {
                Some(holon_core::Value::Record(r)) => r.get("body").cloned(),
                _ => None,
            };
            assert_eq!(answered, said, "{body}: {out:?}");
        }
        let zero = holon_core::eval(unit, &[Some(crate::golden::request("POST", "/", r#"{"n":0}"#))], &store).into_vec();
        let n = match zero.first().cloned().flatten() {
            Some(holon_core::Value::Record(r)) => match r.get("body") {
                Some(holon_core::Value::Record(b)) => b.get("n").cloned(),
                _ => None,
            },
            _ => None,
        };
        assert!(matches!(n, Some(holon_core::Value::Number(z)) if z == 0.0 && z.is_sign_negative()), "-0 for 0: {zero:?}");
    }

    /// The function `f` of a flow, as core evaluates it, given its inputs by name.
    fn ran(src: &str, given: &[(&str, holon_core::Value)]) -> Option<holon_core::Value> {
        let doc = compiled(src).doc;
        let mut store = MapResolver::new();
        text::restore(&doc, &mut store, &Names::new());
        let hash = doc.nodes.iter().find_map(|n| match &n.data.body {
            crate::canvas::PlacedBody::Composite { hash } => Some(hash.clone()),
            _ => None,
        });
        let (_, unit) = crate::composites::resolve(&store, &hash.expect("f is placed")).unwrap();
        // Called, as `f(…)` calls it: its trigger arrives (a function with a step that can fail
        // ties its steps to it, stage 3 step 4).
        let inputs: Vec<Option<holon_core::Value>> = unit
            .inputs
            .iter()
            .map(|p| given.iter().find(|(n, _)| *n == p.name).map(|(_, v)| v.clone()).or_else(|| (p.name == TRIGGER).then_some(holon_core::Value::Boolean(true))))
            .collect();
        holon_core::eval(unit, &inputs, &store).into_vec().remove(0)
    }

    /// **Guards:** what follows `?.` in a chain is read only where what the `?.` read is there,
    /// as JavaScript's chain stops at a missing or null value: `o?.a.b` is nothing for a missing
    /// or null `o`, fails for one whose `a` is missing or null, and is the `b` of an `a` there;
    /// `(o?.a).b`, the chain cut by its parentheses, fails for a missing `o` too; `o?.a?.b` is
    /// nothing wherever a part is missing. Each form is taken (written back as it reads).
    /// **Why:** stage 3 step 4 made a plain read of a missing value fail, and `o?.a.b` read `.b`
    /// wherever its line was reached: it failed where JavaScript gives undefined.
    /// **If it fails:** the form, the value it was given, and what it gave against JavaScript's.
    #[test]
    fn what_follows_a_question_dot_is_read_only_where_its_value_is_there() {
        // What JavaScript gives `f` for each value of `o`: `throws`, `undefined` or the value.
        let given = ["missing", "null", "{}", r#"{"a":null}"#, r#"{"a":{}}"#, r#"{"a":{"b":1}}"#];
        let forms: [(&str, [&str; 6]); 6] = [
            ("o?.a.b", ["undefined", "undefined", "throws", "throws", "undefined", "1"]),
            ("o?.[\"a\"].b", ["undefined", "undefined", "throws", "throws", "undefined", "1"]),
            ("o?.a[\"b\"]", ["undefined", "undefined", "throws", "throws", "undefined", "1"]),
            ("(o?.a).b", ["throws", "throws", "throws", "throws", "undefined", "1"]),
            ("o?.a?.b", ["undefined", "undefined", "undefined", "undefined", "undefined", "1"]),
            ("o.a?.b", ["throws", "throws", "undefined", "undefined", "undefined", "1"]),
        ];
        let mut wrong = Vec::new();
        for (form, want) in forms {
            let src = format!("import {{ flow, route }} from \"holon\"\n\nflow(\"f\", {{ deployment: {{ port: 8080 }} }})\n\nfunction f(o) {{\n  return {form}\n}}\n\nroute.post(\"/\", (req) => f(req.json))\n");
            if let Err(e) = crate::lang::compile(&src) {
                wrong.push(format!("{form}: not taken: {e}"));
                continue;
            }
            let doc = compiled(&src).doc;
            let mut store = MapResolver::new();
            text::restore(&doc, &mut store, &Names::new());
            let hash = doc.nodes.iter().find_map(|n| match &n.data.body {
                crate::canvas::PlacedBody::Composite { hash } => Some(hash.clone()),
                _ => None,
            });
            let (_, unit) = crate::composites::resolve(&store, &hash.expect("f is placed")).unwrap();
            // (One that can't fail has no `failed` output.)
            let failed = unit.outputs.iter().position(|p| p.name == FAILED);
            for (value, want) in given.iter().zip(want) {
                let o = (*value != "missing").then(|| holon_core::parse_json(value).expect("JSON"));
                let inputs: Vec<Option<holon_core::Value>> = unit.inputs.iter().map(|p| if p.name == TRIGGER { Some(holon_core::Value::Boolean(true)) } else { o.clone() }).collect();
                let outs = holon_core::eval(unit, &inputs, &store).into_vec();
                let got = match (&outs[0], failed.and_then(|i| outs[i].as_ref())) {
                    (_, Some(_)) => "throws".to_string(),
                    (None, None) => "undefined".to_string(),
                    (Some(v), None) => holon_core::stringify_json(v).unwrap_or_default(),
                };
                if got != want {
                    wrong.push(format!("{form} given {value}: {got}, where JavaScript's is {want}"));
                }
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    /// Guards: every application of a higher-order leaf's function (each leaf in `PASSES_EXTRA`) is
    /// a step, as each node of a composite is, so the steps a round takes grow with the items it
    /// goes over; a budget of exactly the steps a function takes gives what plain `eval` gives,
    /// and one fewer runs out; and the budget, which a function's applications take a batch at a
    /// time and give back what they don't use, counts what an observer asked one step at a time
    /// does.
    /// Why: the step budget (`max_steps`) is what bounds a round's work. A leaf that applied its
    /// function without asking for a step would let `range(10000).map(..range(10000).map(..))`
    /// run past the budget, holding a worker as long as it liked, with no step counted.
    /// If it fails: the named leaf applies its function off `at_item` (eval.rs); route it through
    /// `at_item`, or `apply`, which asks for the step. A new higher-order leaf with no case here
    /// fails too: add its spelling to `CASES`.
    #[test]
    fn every_function_a_higher_order_leaf_applies_is_a_step_and_the_budget_holds_it() {
        use holon_core::{eval_observed, Budgeted, Observer, Value};
        /// Each step asked one at a time: the default `take_steps`.
        struct OneByOne(u64);
        impl Observer for OneByOne {
            fn step(&mut self) -> bool {
                self.0 += 1;
                true
            }
        }
        let numbers = |n: usize| Value::List((0..n).map(|i| Value::Number(i as f64)).collect());
        let json = |n: usize| Value::Text(format!("[{}]", (0..n).map(|i| i.to_string()).collect::<Vec<_>>().join(",")));
        // Each higher-order leaf, written so its function goes over every item.
        type Given<'a> = &'a dyn Fn(usize) -> Value;
        let cases: [(&str, &str, Given); 14] = [
            ("map", "return xs.map((x) => x + 1)", &numbers),
            ("map", "return xs.map((x) => (x + 1) * 2 - 3)", &numbers),
            ("fold", "return xs.reduce((a, x) => a + x, 0)", &numbers),
            ("any", "return xs.some((x) => x < 0)", &numbers),
            ("all", "return xs.every((x) => x >= 0)", &numbers),
            ("filter", "return xs.filter((x) => x > 1)", &numbers),
            ("find", "return xs.find((x) => x < 0)", &numbers),
            ("find_index", "return xs.findIndex((x) => x < 0)", &numbers),
            ("find_last", "return xs.findLast((x) => x < 0)", &numbers),
            ("find_last_index", "return xs.findLastIndex((x) => x < 0)", &numbers),
            ("sort_by", "return xs.toSorted((a, b) => b - a)", &numbers),
            ("group_by", "return Object.groupBy(xs, (x) => `${x % 3}`)", &numbers),
            ("json_parse", "return JSON.parse(xs, (k, v) => (k === \"x\" ? 0 : v))", &json),
            ("json_stringify", "return JSON.stringify(xs, (k, v) => (k === \"x\" ? 0 : v))", &numbers),
        ];
        let named: std::collections::BTreeSet<&str> = cases.iter().map(|c| c.0).collect();
        assert_eq!(named, PASSES_EXTRA.iter().copied().collect(), "a case for each higher-order leaf");
        let mut per_item = Vec::new();
        for (leaf, body, given) in cases {
            let doc = compiled(&with_f("xs", body)).doc;
            let mut store = MapResolver::new();
            text::restore(&doc, &mut store, &Names::new());
            let hash = doc.nodes.iter().find_map(|n| match &n.data.body {
                crate::canvas::PlacedBody::Composite { hash } => Some(hash.clone()),
                _ => None,
            });
            let (_, unit) = crate::composites::resolve(&store, &hash.expect("f is placed")).unwrap();
            assert!(store.units().any(|u| matches!(&u.body, holon_core::UnitBody::Primitive { name } if name == leaf)), "{body} uses {leaf}");
            // A function with a step that can fail (a parse) takes its reach, last: it is called.
            let reached = unit.inputs.last().is_some_and(|p| p.name == TRIGGER);
            let given = |n: usize| -> Vec<Option<Value>> { std::iter::once(Some(given(n))).chain(reached.then_some(Some(Value::Boolean(true)))).collect() };
            let steps = |n: usize| {
                let mut b = Budgeted::new(u64::MAX);
                eval_observed(unit, &given(n), &store, &mut b);
                u64::MAX - b.left
            };
            let (few, many) = (steps(20), steps(40));
            let mut one_by_one = OneByOne(0);
            eval_observed(unit, &given(40), &store, &mut one_by_one);
            assert_eq!(one_by_one.0, many, "{body}: the budget, taken a batch at a time, counts other steps than one at a time");
            assert!(many - few >= 20, "{body}: {few} steps over 20 items, {many} over 40: an application isn't a step");
            per_item.push((many - few) / 20);
            // Exactly its steps: what plain eval gives. One fewer: it runs out.
            let plain = holon_core::eval(unit, &given(40), &store).into_vec();
            let mut enough = Budgeted::new(many);
            assert_eq!(eval_observed(unit, &given(40), &store, &mut enough).into_vec(), plain, "{body}");
            assert!(!enough.exhausted && enough.left == 0, "{body}");
            let mut short = Budgeted::new(many - 1);
            let gave = eval_observed(unit, &given(40), &store, &mut short).into_vec();
            assert!(short.exhausted, "{body}: one step short of its {many} and it didn't run out");
            // And none at all: its first node, outside any function, refused.
            let mut none = Budgeted::new(0);
            eval_observed(unit, &given(40), &store, &mut none);
            assert!(none.exhausted, "{body}: no steps and it didn't run out");
            // Where an application that gives nothing makes the leaf give nothing, one step short
            // of the steps that make the value gives none: it stopped there, not went on.
            // (`group_by`, `json_parse` and `json_stringify` read nothing as a value: an item left
            // out, a `null`; the round fails all the same, on `exhausted`.) Those are all its
            // steps but where the function's failures are joined after its value (a `coalesce`
            // each, stage 3 step 6: `(x + 1) * 2 - 3` joins three's): the fewest that make it,
            // found by halving.
            if !["group_by", "json_parse", "json_stringify"].contains(&leaf) {
                let value = |budget: u64| eval_observed(unit, &given(40), &store, &mut Budgeted::new(budget)).into_vec().into_iter().next().flatten();
                let (mut lo, mut hi) = (0, many);
                while hi - lo > 1 {
                    let mid = lo + (hi - lo) / 2;
                    if value(mid) == plain[0] { hi = mid } else { lo = mid }
                }
                let short = value(hi - 1);
                assert!(short.is_none(), "{body}: one step short of the {hi} that make its value, it still gave {short:?}: it went on past the budget");
                assert!(hi == many || gave.first().is_some_and(|v| *v == plain[0]), "{body}: its last steps join its failures, after its value");
            }
        }
        // Each node of the function is a step too: three more nodes, three more steps an item.
        assert!(per_item[1] >= per_item[0] + 3, "a function's nodes aren't steps: {per_item:?}");
    }

    /// A flow whose function `f(params)` is `body`, called with as many of the action's values.
    fn with_f(params: &str, body: &str) -> String {
        let args = ["x.a", "x.b"][..params.split(',').count()].join(", ");
        format!("import {{ action, flow }} from \"holon\"\nimport state from \"state\"\n\nflow(\"f\")\n\nfunction f({params}) {{\n{body}\n}}\n\nexport const t = action((x) => {{\n  state.x = f({args})\n}})\n")
    }

    /// `===` with a side missing: as JavaScript's where one is (`false`, and `!==` `true`), and
    /// nothing where both are, so two missing values never count as equal (the owner, 2026-12-18:
    /// "Never equal": an unset secret and a header left out are no match). `x === undefined` and
    /// `x !== undefined` say whether `x` arrived, wherever a value goes, and an `if` on them may
    /// return (stage 3, step 2).
    /// Why: the reader's `===` was `equals`, nothing where a side was missing, so a guard such as
    /// `if (role !== "admin") return status(403)` answered 404 to a request with no role, where
    /// JavaScript answers 403; and "is it there" could only be asked around writes.
    /// If it fails: lower.rs's `BinOp::Eq`/`Ne` arms place `strict_equals`, ts.rs reads the
    /// `undefined` forms in its `BinaryExpression` arm and `ties` picks the tie; core's
    /// `Op::StrictEquals` decides the value.
    #[test]
    fn a_missing_side_makes_strict_equality_false_and_two_make_it_nothing() {
        use holon_core::Value::{Boolean, Number};
        let (one, two) = (Number(1.0), Number(2.0));
        let yes = Some(Boolean(true));
        let no = Some(Boolean(false));
        let eq = with_f("a, b", "  return a === b");
        assert_eq!(ran(&eq, &[("a", one.clone()), ("b", one.clone())]), yes);
        assert_eq!(ran(&eq, &[("a", one.clone()), ("b", two.clone())]), no);
        assert_eq!(ran(&eq, &[("a", one.clone())]), no, "b missing: false, as JavaScript's");
        assert_eq!(ran(&eq, &[("b", one.clone())]), no, "a missing: false");
        assert_eq!(ran(&eq, &[]), None, "both missing: never equal, nothing");
        let ne = with_f("a, b", "  return a !== b");
        assert_eq!(ran(&ne, &[("a", one.clone()), ("b", one.clone())]), no);
        assert_eq!(ran(&ne, &[("a", one.clone())]), yes, "b missing: true, as JavaScript's");
        assert_eq!(ran(&ne, &[]), None, "both missing: nothing, so no guard lets it through");
        let missing = with_f("a", "  return a === undefined");
        assert_eq!(ran(&missing, &[]), yes);
        assert_eq!(ran(&missing, &[("a", Number(0.0))]), no, "0 is there");
        let there = with_f("a", "  return undefined !== a");
        assert_eq!(ran(&there, &[("a", Boolean(false))]), yes, "false is there");
        assert_eq!(ran(&there, &[]), no);
        let returns = with_f("a", "  if (a !== undefined) {\n    return 1\n  }\n  return 2");
        assert_eq!(ran(&returns, &[("a", two.clone())]), Some(one.clone()), "an if on it may return");
        assert_eq!(ran(&returns, &[]), Some(two.clone()));
        let early = with_f("a", "  if (a === undefined) return 0\n  return a");
        assert_eq!(ran(&early, &[]), Some(Number(0.0)));
        assert_eq!(ran(&early, &[("a", two.clone())]), Some(two));
    }

    /// `base[i]` with a number reads a list's item, as JavaScript's, on a list or on a value of no
    /// known type (an entry's `e[0]`); on a record, the field the number names; on a text it is
    /// refused, naming its two forms. Any other key reads a record's field, as before.
    #[test]
    fn a_number_index_reads_a_list_s_item() {
        use holon_core::Value::{List, Number, Record, Text};
        let t = |s: &str| Text(s.into());
        let pairs = List(vec![List(vec![t("a"), Number(1.0)]), List(vec![t("b"), Number(2.0)])]);
        assert_eq!(
            ran(&with_f("entries", "  return entries.map((e) => [e[0], e[1] * 2])"), &[("entries", pairs)]),
            Some(List(vec![List(vec![t("a"), Number(2.0)]), List(vec![t("b"), Number(4.0)])]))
        );
        let xs = List(vec![Number(10.0), Number(20.0)]);
        assert_eq!(ran(&with_f("xs", "  return xs[1]"), &[("xs", xs.clone())]), Some(Number(20.0)));
        assert_eq!(ran(&with_f("xs", "  return xs[5]"), &[("xs", xs.clone())]), None, "past its end, as JavaScript's undefined");
        assert_eq!(ran(&with_f("xs", "  return xs[-1]"), &[("xs", xs)]), None, "a negative index too");
        let r = Record([("0".to_string(), t("zero")), ("a".to_string(), Number(1.0))].into());
        assert_eq!(ran(&with_f("r: object", "  return r[0]"), &[("r", r.clone())]), Some(t("zero")), "r[0] is r[\"0\"]");
        assert_eq!(ran(&with_f("r, k", "  return r[k]"), &[("r", r), ("k", t("a"))]), Some(Number(1.0)));
        let (_, _, m) = error(&with_f("s: string", "  return s[0]"));
        assert!(m.starts_with("a text's character is s.at(i)"), "{m}");
    }

    /// A function's port written with a type is known to be one, inside the function and inside
    /// a function it gives a value to: `.length` picks the leaf by it.
    #[test]
    fn a_typed_port_picks_length_by_its_type() {
        use holon_core::Value::{Bytes, List, Number, Text};
        let t = |s: &str| Text(s.into());
        assert_eq!(ran(&with_f("xs: string[]", "  return xs.length"), &[("xs", List(vec![t("a"), t("b"), t("c")]))]), Some(Number(3.0)));
        assert_eq!(ran(&with_f("s: string", "  return s.length"), &[("s", t("héllo"))]), Some(Number(5.0)));
        assert_eq!(ran(&with_f("b: Uint8Array", "  return b.length"), &[("b", Bytes(vec![1, 2]))]), Some(Number(2.0)));
        assert_eq!(
            ran(&with_f("xs: string[], ys", "  return ys.map((y) => y + xs.length)"), &[("xs", List(vec![t("a")])), ("ys", List(vec![Number(1.0), Number(2.0)]))]),
            Some(List(vec![Number(2.0), Number(3.0)])),
            "a typed value taken from around a function"
        );
        let (_, _, m) = error(&with_f("xs", "  return xs.length"));
        assert!(m.starts_with(".length is a text's text_length or a list's length"), "untyped, still refused: {m}");
    }

    /// A flow whose function `pick` is `body`.
    fn with_pick(body: &str) -> String {
        format!("import {{ action, flow }} from \"holon\"\nimport state from \"state\"\n\nflow(\"f\")\n\nfunction pick(op, v) {{\n{body}\n}}\n\nexport const t = action(() => {{\n  state.x = pick(\"inv\", 1)\n}})\n")
    }

    const PICK: &str = r#"  switch (op) {
    case "inv":
      return 1 / v
    case "neg":
    case "minus":
      return 0 - v
    default:
      return 99
  }"#;

    /// A `switch` that returns is a `match` (match-L4.md §4): the guards written out by hand are
    /// the same unit.
    #[test]
    fn a_switch_is_the_same_unit_as_its_guards_written_by_hand() {
        // Its arms are the first that arrived, a null included, as JavaScript's `switch` returns a
        // case's null: by hand, `coalesce`. A chain of `??` reads each arm through `drop_null`
        // (a null counts as missing there), so it is another unit.
        let coalescing = |body: &str| with_pick(body).replace("import { action, flow }", "import { action, coalesce, flow }");
        let by_hand = "  const m1 = op == \"inv\"\n  const m2 = op == \"neg\" || op == \"minus\"\n  return coalesce(coalesce(m1 ? 1 / v : undefined, m2 ? 0 - v : undefined), !(m1 || m2) ? 99 : undefined)";
        assert_eq!(hash_of(&compiled(&with_pick(PICK)).doc), hash_of(&compiled(&coalescing(by_hand)).doc));
        let nullish = "  const m1 = op == \"inv\"\n  const m2 = op == \"neg\" || op == \"minus\"\n  return (m1 ? 1 / v : undefined) ?? (m2 ? 0 - v : undefined) ?? (!(m1 || m2) ? 99 : undefined)";
        assert_ne!(hash_of(&compiled(&with_pick(PICK)).doc), hash_of(&compiled(&with_pick(nullish)).doc));
        // Without a default, the chain alone.
        let no_default = PICK.replace("    case \"minus\":\n", "").replace("    default:\n      return 99\n", "");
        let by_hand = "  return coalesce(op == \"inv\" ? 1 / v : undefined, op == \"neg\" ? 0 - v : undefined)";
        assert_eq!(hash_of(&compiled(&with_pick(&no_default)).doc), hash_of(&compiled(&coalescing(by_hand)).doc));
        // One case and a default: the default guarded by the case's own comparison, negated.
        let d = compiled(
            r#"import { flow, route } from "holon"

flow("f", { deployment: { port: 8000 } })

route.post("/t", (req) => {
  switch (req.json.x) {
    case 1:
      return "one"
    default:
      return "other"
  }
})
"#,
        )
        .doc;
        // Wherever the subject's read puts it (a subject that can fail is read where the switch
        // is, before its cases: stage 3 step 4).
        let l = leaves(&d);
        assert!(l.windows(8).any(|w| w == ["const", "strict_equals", "const", "guard", "not", "const", "guard", "coalesce"]), "{l:?}");
    }

    /// Every row of match-L4.md §3, through the lowered unit.
    #[test]
    fn a_switch_chooses_one_case_and_its_absence_is_the_switchs() {
        use holon_core::Value::{Boolean, Number, Text};
        let t = |s: &str| Some(Text(s.into()));
        let n = |x: f64| Some(Number(x));
        let pick = with_pick(PICK);
        assert_eq!(picked(&pick, None, n(2.0)), n(99.0), "the subject absent: it equals no case, so the default, as JavaScript's switch");
        assert_eq!(picked(&pick, t("inv"), n(2.0)), n(0.5), "the case chosen, present");
        assert_eq!(picked(&pick, t("inv"), n(0.0)), None, "the case chosen, absent: absent, not the default");
        assert_eq!(picked(&pick, t("neg"), n(0.0)), n(0.0), "another case absent: no effect");
        assert_eq!(picked(&pick, t("minus"), n(3.0)), n(-3.0), "a second label of a case");
        assert_eq!(picked(&pick, t("zzz"), None), n(99.0), "no case matched: the default, whatever the cases");
        let no_default = with_pick(&PICK.replace("    default:\n      return 99\n", ""));
        assert_eq!(picked(&no_default, t("zzz"), n(1.0)), None, "no case matched, no default: absent");
        let absent_default = with_pick(&PICK.replace("return 99", "return 2 / v"));
        assert_eq!(picked(&absent_default, t("zzz"), n(0.0)), None, "the default chosen, absent: absent");
        // `equals` doesn't coerce: a number is never a text.
        let kinds = with_pick("  switch (op) {\n    case 1:\n      return \"one\"\n    case \"1\":\n      return \"text one\"\n    case true:\n      return \"yes\"\n    default:\n      return v\n  }");
        assert_eq!(picked(&kinds, n(1.0), None), t("one"));
        assert_eq!(picked(&kinds, t("1"), None), t("text one"));
        assert_eq!(picked(&kinds, Some(Boolean(true)), None), t("yes"));
        assert_eq!(picked(&kinds, Some(Boolean(false)), None), None);
    }

    /// `c ? a : b` chooses as JavaScript does: the side chosen is the answer, absent if it is, and
    /// `c` absent takes the else. An `if` on an absent `c` takes neither branch, so its answer is
    /// absent (§6.4); with `c` there it chooses as the ternary does. The `if` and its early-return
    /// form are one unit.
    #[test]
    fn a_ternary_chooses_and_its_chosen_sides_absence_is_its() {
        use holon_core::Value::{Boolean, Number, Text};
        let ternary = with_pick("  return op ? v : \"other\"");
        let other = Some(Text("other".into()));
        assert_eq!(picked(&ternary, Some(Boolean(true)), Some(Number(1.0))), Some(Number(1.0)));
        assert_eq!(picked(&ternary, Some(Boolean(true)), None), None, "the then chosen, absent: absent, not the else");
        assert_eq!(picked(&ternary, Some(Boolean(false)), None), other, "the else chosen");
        assert_eq!(picked(&ternary, None, Some(Number(1.0))), other, "the condition absent: the else, as ?: takes undefined");
        let ifs = ["  if (op) {\n    return v\n  } else {\n    return \"other\"\n  }", "  if (op) {\n    return v\n  }\n  return \"other\""].map(with_pick);
        for pick in &ifs {
            assert_eq!(picked(pick, Some(Boolean(true)), Some(Number(1.0))), Some(Number(1.0)), "{pick}");
            assert_eq!(picked(pick, Some(Boolean(true)), None), None, "{pick}");
            assert_eq!(picked(pick, Some(Boolean(false)), None), other, "{pick}");
            assert_eq!(picked(pick, None, Some(Number(1.0))), None, "the condition absent: neither branch, {pick}");
        }
        assert_eq!(hash_of(&compiled(&ifs[0]).doc), hash_of(&compiled(&ifs[1]).doc));
        // A name either branch changes keeps the value it had before the `if`, where its
        // condition is absent: changed in both, in the then alone, in the else alone.
        let names = with_pick("  let fee = 1\n  let tax = 0\n  if (op) {\n    fee = v\n    tax = 2\n  } else {\n    fee = 3\n  }\n  return fee * 10 + tax");
        assert_eq!(picked(&names, Some(Boolean(true)), Some(Number(5.0))), Some(Number(52.0)));
        assert_eq!(picked(&names, Some(Boolean(false)), Some(Number(5.0))), Some(Number(30.0)));
        assert_eq!(picked(&names, None, Some(Number(5.0))), Some(Number(10.0)), "neither branch: each name as it was");
        // The fallback written as one still falls.
        let fallback = with_pick("  return (op ? v : undefined) ?? \"other\"");
        assert_eq!(picked(&fallback, Some(Boolean(true)), None), other);
    }

    #[test]
    fn a_case_is_a_literal_matched_once() {
        let switch = |cases: &str| {
            let src = "import { flow, route } from \"holon\"\n\nflow(\"f\", { deployment: { port: 8000 } })\n\nroute.post(\"/t\", (req) => {\n  const x = req.json.x\n  switch (x) {\nCASES\n  }\n})\n";
            error(&src.replace("CASES", cases))
        };
        // What isn't a literal, the reader refuses.
        let literal = "a case is a literal: a number, a text, true or false; to test a condition, use if";
        assert_eq!(switch("    case x:\n      return 1"), (8, 10, literal.into()));
        assert_eq!(switch("    case 1:\n      return 1\n    case x > 2:\n      return 2"), (10, 10, literal.into()));
        assert_eq!(switch("    case `${x}`:\n      return 1"), (8, 10, literal.into()));
        assert_eq!(switch("    case [1]:\n      return 1"), (8, 10, literal.into()));
        assert_eq!(switch("    case \"add\":\n      return 1\n    case \"add\":\n      return 2"), (10, 10, "\"add\" is a case twice; the second could never be chosen".into()));
        assert_eq!(switch("    case 1:\n    case 2:\n      return 1\n    case 1.0:\n      return 2"), (11, 10, "1 is a case twice; the second could never be chosen".into()), "named by its value, which 1.0 is");
    }

    /// A streamed reply answers with its call's status: the respond's status input, wired from
    /// the call's `status`. A computed status is the same input, and a number written out the
    /// param, as before.
    #[test]
    fn a_respond_takes_a_computed_status_on_its_status_input() {
        let into = |d: &FlowDocument, node: &str, port: &str| {
            d.edges.iter().find(|w| w.target == node && w.target_handle.as_deref() == Some(port)).map(|w| w.source.clone())
        };
        let streamed = compiled(
            r#"import { flow, respond, route } from "holon"
import a from "host:a.com"

flow("f", { deployment: { port: 8200 } })

route.post("/ask", async (req) => {
  const sent = await a.post("/x", { body: req.json, stream: true })
  return respond(sent.body, { stream: true })
})
"#,
        )
        .doc;
        let respond = streamed.nodes.iter().find(|n| n.data.name == "respond").unwrap();
        assert_eq!((respond.param("status_input"), respond.param("status")), ("true", "200"));
        let field = streamed.nodes.iter().find(|n| Some(&n.id) == into(&streamed, &respond.id, "status").as_ref()).unwrap();
        let call = streamed.nodes.iter().find(|n| n.data.name == "http_stream").unwrap();
        assert_eq!((field.data.name.as_str(), field.param("name")), ("field", "status"));
        assert_eq!(into(&streamed, &field.id, "record"), Some(call.id.clone()));
        let computed = compiled("import { flow, route, status } from \"holon\"\n\nflow(\"f\", { deployment: { port: 8200 } })\n\nroute.post(\"/a\", (req) => status(req.json.code, { ok: false }) ?? status(400))\n").doc;
        let respond = computed.nodes.iter().find(|n| n.data.name == "respond").unwrap();
        assert_eq!((respond.param("status_input"), respond.param("missing")), ("true", "400"));
        assert!(into(&computed, &respond.id, "status").is_some());
        let written = compiled("import { flow, route, status } from \"holon\"\n\nflow(\"f\", { deployment: { port: 8200 } })\n\nroute.post(\"/a\", () => status(201, { ok: true }))\n").doc;
        let respond = written.nodes.iter().find(|n| n.data.name == "respond").unwrap();
        assert_eq!((respond.param("status_input"), respond.param("status")), ("false", "201"));
    }

    /// **Guards:** a list method whose function fails on an item fails with its message naming
    /// that item, by its place in the list whichever way the method walks it (`findLast` from the
    /// end), and a list in that function names its item of the item; a comparator's, a reviver's,
    /// a replacer's and a fold's failure says why and names no item; both evaluators give the
    /// same.
    /// **Why:** stage 3 step 7: such a failure said why, never where ("cannot compare a text with
    /// a number" for a list of a hundred orders).
    /// **If it fails:** the method, and what the route answered.
    #[test]
    fn a_list_methods_failure_names_its_item() {
        use holon_core::{eager::eval_eager, Value};
        // The 2nd item and the 4th hold a text where a number is compared or computed with.
        let body = r#"{"xs":[{"n":5},{"n":"x"},{"n":0},{"n":"y"}],"ys":[{"zs":[1]},{"zs":[1,"q"]}]}"#;
        let cases = [
            ("xs.map((p) => p.n > 1)", Some("the 2nd item")),
            ("xs.map((p, i) => p.n > i)", Some("the 2nd item")),
            ("xs.flatMap((p) => [p.n > 1])", Some("the 2nd item")),
            ("Array.from(xs, (p) => p.n > 1)", Some("the 2nd item")),
            ("xs.filter((p) => p.n > 1)", Some("the 2nd item")),
            ("xs.some((p) => p.n > 9)", Some("the 2nd item")),
            ("xs.every((p) => p.n > 1)", Some("the 2nd item")),
            ("xs.find((p) => p.n > 9)", Some("the 2nd item")),
            ("xs.findIndex((p) => p.n > 9)", Some("the 2nd item")),
            ("xs.findLast((p) => p.n > 9)", Some("the 4th item")),
            ("xs.findLastIndex((p) => p.n > 9)", Some("the 4th item")),
            ("Object.groupBy(xs, (p) => p.n > 1 ? \"big\" : \"small\")", Some("the 2nd item")),
            ("ys.map((y) => y.zs.filter((z) => z > 0))", Some("the 2nd item of the 2nd item")),
            ("xs.toSorted((p, q) => p.n - q.n)", None),
            ("xs.reduce((s, p) => s + p.n * 1, 0)", None),
            ("xs.reduceRight((s, p) => s + p.n * 1, 0)", None),
            ("JSON.parse(JSON.stringify(xs), (k, v) => typeof v === \"string\" ? v > 1 : v)", None),
            ("JSON.stringify(xs, (k, v) => typeof v === \"string\" ? v > 1 : v)", None),
        ];
        let routes: String = cases.iter().enumerate().map(|(i, (call, _))| format!("\nroute.post(\"/{i}\", (req) => {{\n  const xs = req.json.xs\n  const ys = req.json.ys\n  return {call}\n}})\n")).collect();
        let src = format!("import {{ flow, route }} from \"holon\"\n\nflow(\"f\", {{ deployment: {{ port: 8000 }} }})\n{routes}");
        let doc = compiled(&src).doc;
        let mut store = MapResolver::new();
        text::restore(&doc, &mut store, &Names::new());
        let server = crate::flow::derive_server(&doc.nodes, &doc.edges, &mut store, "8000", doc.unit_settings());
        for (i, (call, item)) in cases.iter().enumerate() {
            let e = server.endpoints.iter().find(|e| e.path == format!("/{i}")).unwrap_or_else(|| panic!("{call}: no route"));
            let unit = store.resolve(&parse_hash(&e.hash).unwrap()).unwrap();
            let inputs = [Some(crate::golden::request("POST", &e.path, body))];
            let out = holon_core::eval(unit, &inputs, &store).into_vec();
            assert_eq!(out, eval_eager(unit, &inputs, &store), "{call}: both evaluators give the same");
            let Some(Some(Value::Record(r))) = out.first() else { panic!("{call}: {out:?}") };
            assert_eq!(r.get("status"), Some(&Value::Number(500.0)), "{call}: {out:?}");
            let message = match r.get("body") {
                Some(Value::Record(b)) => match b.get("error") {
                    Some(Value::Text(m)) => m.clone(),
                    other => panic!("{call}: {other:?}"),
                },
                other => panic!("{call}: {other:?}"),
            };
            match item {
                Some(item) => {
                    let why = message.strip_suffix(&format!(", at {item}")).unwrap_or_else(|| panic!("{call}: {message:?} names no {item}"));
                    assert!(why.starts_with("cannot ") && !why.contains(", at "), "{call}: {message:?}");
                }
                None => assert!(message.starts_with("cannot ") && !message.contains(", at "), "{call}: {message:?} names an item"),
            }
        }
    }
}
